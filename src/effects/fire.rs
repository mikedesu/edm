//! A fire along the bottom of the picture. Each band of the spectrum fuels the flames above
//! it, so the fire stands tall where the sound is. The low notes burn in the middle and the
//! high ones out at both sides, which heaps the fire up like a bonfire.

use super::{Effect, NOISE_PERIOD, Random, Scene, keep, noise};
use crate::canvas::{Canvas, Gradient, Rgb, scale};

/// The colour of heat, from cold to as hot as it gets.
pub(super) const GLOW: Gradient = Gradient(&[
    (0.00, [0.00, 0.00, 0.00]),
    (0.08, [0.14, 0.01, 0.00]),
    (0.25, [0.60, 0.05, 0.00]),
    (0.45, [1.00, 0.24, 0.02]),
    (0.70, [1.00, 0.58, 0.06]),
    (0.95, [1.00, 0.86, 0.28]),
    (1.30, [1.00, 1.00, 0.85]),
]);

/// The heat that has the last of the colours above.
pub(super) const HOTTEST: f32 = 1.30;

/// How fast the flames rise, in heights of the picture each second: at rest, and what full
/// bass and a full beat add.
const RISE: f32 = 1.9;
const RISE_BASS: f32 = 0.5;
const RISE_BEAT: f32 = 0.6;

/// The flames over one place rise faster than those over another, by this share of their
/// speed either way. A sudden loud note starts as a straight edge along the whole fire, and
/// this breaks it up on the way to the picture. The speed changes from side to side only.
/// Flames that rose faster low down than higher up, or faster the hotter they are, would
/// catch up with what is above them and pile up into a straight, sharp edge.
const LIFT_UNEVEN: f32 = 0.35;

/// How wide a stretch of even speed is, as a share of the picture's height, and how many of
/// them pass a place each second.
const LIFT_PATCH: f32 = 0.09;
const LIFT_CHANGE: f32 = 1.2;

/// Heat the flames lose each second on their way up. A band at full level starts with a heat
/// of 1, so its flames burn for about `1 / COOL` seconds, and at rest they climb about
/// `RISE / COOL` of the picture's height from the bed in that time.
const COOL: f32 = 1.5;

/// How far heat spreads sideways in a second, as a share of the picture's height. This is
/// what narrows a flame to a point: its edges give their heat to the cold beside them.
const SPREAD: f32 = 0.035;

/// How much of the fire is out of sight under the bottom edge, as a share of the picture's
/// height. The bed is striped with patches of fuel, and from here up the flames have run
/// together.
const SUNK: f32 = 0.14;

/// How uneven the cooling is from place to place, which is what tears the flames into
/// tongues: the least of it as a share of `COOL`, and how much more there is where the air is
/// roughest. Half the second on top of the first comes to 1.
const CALM: f32 = 0.6;
const ROUGH: f32 = 0.8;

/// The size of the rough patches in the air, as a share of the picture's height, and how
/// many times taller than wide they are.
const GRAIN: f32 = 0.07;
const STRETCH: f32 = 2.0;

/// How fast the air pushes the top of the flames sideways at most, in heights of the picture
/// each second, and the share of that it pushes with at the bottom.
const SWAY: f32 = 0.6;
const SWAY_LOW: f32 = 0.25;

/// The fuel there is with no sound at all: enough for low flames along the bottom.
const EMBERS: f32 = 0.24;

/// How much the fuel flickers from one place to the next, as a share of itself either way,
/// how wide a patch of even fuel is as a share of the picture's height, and how many patches
/// pass a place each second.
const UNEVEN: f32 = 0.55;
const PATCH: f32 = 0.045;
const FLICKER: f32 = 12.0;

/// Fuel a full beat adds for a moment, as a share of what is there.
const PUFF: f32 = 0.35;

/// How long the fire under a column takes to follow its fuel, in seconds: the quickest
/// columns and the slowest. That they differ is what stops a sudden loud note from rising
/// as one straight edge. And how many times a second a column changes its pace.
const CATCH_QUICK: f32 = 0.04;
const CATCH_SLOW: f32 = 0.22;
const CATCH_CHANGE: f32 = 0.6;

/// The air is worked out at every so many pixels across and blended between them. It
/// changes far more slowly than that, and working it out is most of the cost.
const AIR_STEP: usize = 4;

/// Steps of colour the heat is shown in.
const SHADES: usize = 256;

/// The light the fire throws on the dark around it, and how far up it reaches as a share of
/// the picture's height.
const SHINE: Rgb = [0.13, 0.02, 0.00];
const SHINE_REACH: f32 = 0.45;

/// Sparks a full beat throws up, and sparks full treble throws up each second, for every
/// hundred pixels of width. And the most there can be at once.
const SPARKS_BEAT: f32 = 14.0;
const SPARKS_TREBLE: f32 = 10.0;
const MOST_SPARKS: usize = 600;

/// How fast the fastest spark climbs and drifts sideways, in heights of the picture each
/// second. Then how long the longest-lived one glows, and how long a spark takes to lose
/// most of its speed, both in seconds.
const SPARK_CLIMB: f32 = 1.3;
const SPARK_DRIFT: f32 = 0.25;
const SPARK_LIFE: f32 = 1.1;
const SPARK_SLOWS: f32 = 1.5;

/// Noise keeps to the middle of its range. This spreads it over the whole of it.
pub(super) fn stretched(noise: f32) -> f32 {
    ((noise - 0.25) * 2.0).clamp(0.0, 1.0)
}

struct Spark {
    /// Where it is, in pixels.
    x: f32,
    y: f32,
    /// How fast it moves, in pixels each second: to the right, and upward.
    across: f32,
    up: f32,
    /// What is left of its glow, from 1 down to nothing.
    glow: f32,
    /// The glow it loses each second.
    fade: f32,
}

pub struct Fire {
    /// The size of the picture.
    width: usize,
    height: usize,
    /// Rows of heat there are: those of the picture, and the ones out of sight under it.
    rows: usize,
    /// How hot each pixel is, row after row from the top. Nothing is 0, and the bed of the
    /// fire under a band at full level is 1.
    heat: Vec<f32>,
    /// The heat one picture earlier.
    before: Vec<f32>,
    /// The fuel under each column.
    fuel: Vec<f32>,
    /// How fast the flames over each column rise, as a share of the usual speed.
    lift: Vec<f32>,
    /// How rough the air is along the row being worked on, and which way it pushes: one
    /// number for every `AIR_STEP` pixels.
    rough: Vec<f32>,
    push: Vec<f32>,
    /// The colours of heat from none to the hottest there is a colour for.
    shades: Vec<Rgb>,
    /// How far the rough air has risen, in patches of it.
    risen: f32,
    /// How far three things that change with time have run, each in patches of its own
    /// noise: the flicker of the fuel, the pace of the columns, and their speed of rising.
    flicker: f32,
    pace: f32,
    lifting: f32,
    sparks: Vec<Spark>,
    /// Sparks owed for the treble so far: less than one.
    owed: f32,
    /// The count of beats when the last picture was drawn.
    beats: Option<u64>,
    random: Random,
}

impl Default for Fire {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            rows: 0,
            heat: Vec::new(),
            before: Vec::new(),
            fuel: Vec::new(),
            lift: Vec::new(),
            rough: Vec::new(),
            push: Vec::new(),
            shades: (0..SHADES)
                .map(|shade| GLOW.at(shade as f32 / (SHADES - 1) as f32 * HOTTEST))
                .collect(),
            risen: 0.0,
            flicker: 0.0,
            pace: 0.0,
            lifting: 0.0,
            sparks: Vec::new(),
            owed: 0.0,
            beats: None,
            random: Random::new(),
        }
    }
}

impl Fire {
    /// The heat one picture ago at a point that may lie between pixels. Under the last row
    /// lies the bed of the fire, as hot as its fuel. Off the sides it is as at the edge.
    fn heat_before(&self, x: f32, y: f32) -> f32 {
        let (width, height) = (self.width, self.rows);
        let x = x.clamp(0.0, (width - 1) as f32);
        let (left, top) = (x.floor(), y.floor());
        let (right_share, bottom_share) = (x - left, y - top);
        let left = left as usize;
        let right = (left + 1).min(width - 1);
        let at = |column: usize, row: f32| {
            if row < 0.0 {
                0.0
            } else if row >= height as f32 {
                self.fuel[column]
            } else {
                self.before[row as usize * width + column]
            }
        };
        let upper = at(left, top) + (at(right, top) - at(left, top)) * right_share;
        let lower =
            at(left, top + 1.0) + (at(right, top + 1.0) - at(left, top + 1.0)) * right_share;
        upper + (lower - upper) * bottom_share
    }

    /// Let the heat of the last picture spread sideways for `dt` seconds.
    fn spread(&mut self, dt: f32, aspect: f32) {
        let width = self.width;
        // How far it spreads, as the square of a distance in pixels.
        let reach = SPREAD * self.height as f32 / aspect;
        let spread = reach * reach * dt;
        // One pass moves a share of each pixel's heat to the pixel on either side, which
        // spreads it by twice that share. No more than a quarter can go either way in one
        // pass without leaving a comb in the picture.
        let passes = (spread / 0.5).ceil().max(1.0);
        let share = spread / passes / 2.0;
        let mut row_before = vec![0.0; width];
        for _ in 0..passes as usize {
            for row in self.before.chunks_exact_mut(width) {
                row_before.copy_from_slice(row);
                for x in 0..width {
                    let left = row_before[x.saturating_sub(1)];
                    let right = row_before[(x + 1).min(width - 1)];
                    row[x] += share * (left + right - 2.0 * row_before[x]);
                }
            }
        }
    }

    /// Throw up to `count` sparks out of the fire. More of them come from where it burns
    /// strongly.
    fn throw_sparks(&mut self, count: usize, aspect: f32) {
        let (wide, tall) = (self.width as f32, self.height as f32);
        for _ in 0..count {
            if self.sparks.len() >= MOST_SPARKS {
                break;
            }
            let column = ((self.random.roll() * wide) as usize).min(self.width - 1);
            let fuel = self.fuel[column];
            if self.random.roll() > fuel {
                continue;
            }
            self.sparks.push(Spark {
                x: column as f32,
                y: tall - 1.0 - self.random.roll() * fuel * tall * 0.4,
                across: self.random.between(-1.0, 1.0) * SPARK_DRIFT * tall / aspect,
                up: self.random.between(0.5, 1.0) * SPARK_CLIMB * tall,
                glow: 1.0,
                fade: 1.0 / (self.random.between(0.4, 1.0) * SPARK_LIFE),
            });
        }
    }
}

impl Effect for Fire {
    fn name(&self) -> &'static str {
        "fire"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        let tall = height as f32;
        if (self.width, self.height) != (width, height) {
            (self.width, self.height) = (width, height);
            self.rows = height + (tall * SUNK).ceil() as usize;
            self.heat = vec![0.0; width * self.rows];
            self.before = vec![0.0; width * self.rows];
            self.fuel = vec![0.0; width];
            self.lift = vec![1.0; width];
            self.rough = vec![0.0; width / AIR_STEP + 2];
            self.push = vec![0.0; width / AIR_STEP + 2];
            self.sparks.clear();
        }
        let rows = self.rows;
        let (sound, dt, aspect) = (scene.sound, scene.dt, scene.pixel_aspect);
        // Places in the noise are wrapped round at its period, where it repeats, so that
        // they never grow too big to be exact.
        let period = NOISE_PERIOD as f32;
        self.flicker = (self.flicker + dt * FLICKER).rem_euclid(period);
        self.pace = (self.pace + dt * CATCH_CHANGE).rem_euclid(period);
        self.lifting = (self.lifting + dt * LIFT_CHANGE).rem_euclid(period);

        // The fuel under each column: the level of its band, flickering from place to place.
        let puff = 1.0 + PUFF * sound.beat;
        for x in 0..width {
            // The lowest band is in the middle and the highest at both edges.
            let outward = (2.0 * x as f32 / (width - 1).max(1) as f32 - 1.0).abs();
            let level = sound.band_at(outward);
            let across = x as f32 * aspect / (tall * PATCH);
            let patch = stretched(noise(across, self.flicker));
            let uneven = 1.0 + UNEVEN * (2.0 * patch - 1.0);
            let wanted = (EMBERS + (1.0 - EMBERS) * level) * uneven * puff;
            // How quick this column is changes from place to place, and slowly with time.
            let slow = stretched(noise(across * 0.4 + 61.0, self.pace));
            let catch_up = CATCH_QUICK + (CATCH_SLOW - CATCH_QUICK) * slow;
            self.fuel[x] += (wanted - self.fuel[x]) * (1.0 - keep(dt, catch_up));

            let fast = stretched(noise(
                x as f32 * aspect / (tall * LIFT_PATCH) + 5.0,
                self.lifting,
            ));
            self.lift[x] = 1.0 + LIFT_UNEVEN * (2.0 * fast - 1.0);
        }

        // Every pixel takes its heat from the one that was under it a moment ago, pushed a
        // little sideways, and loses some. It loses more where the air is rough, and the
        // rough patches rise with the flames, so a tongue of flame keeps its shape on the way
        // up.
        let rise = tall * dt * (RISE + RISE_BASS * sound.bass + RISE_BEAT * sound.beat);
        let (grain_across, grain_up) = (tall * GRAIN / aspect, tall * GRAIN * STRETCH);
        self.risen = (self.risen + rise / grain_up).rem_euclid(period);
        std::mem::swap(&mut self.heat, &mut self.before);
        self.spread(dt, aspect);
        for y in 0..rows {
            let above = (rows - 1 - y) as f32 / tall;
            let patch_up = y as f32 / grain_up + self.risen;
            let sway = SWAY * (SWAY_LOW + (1.0 - SWAY_LOW) * above.min(1.0)) * tall * dt / aspect;
            for point in 0..self.rough.len() {
                let patch_across = (point * AIR_STEP) as f32 / grain_across;
                self.rough[point] = stretched(noise(patch_across, patch_up));
                // A second, wider pattern pushes the flames about.
                self.push[point] =
                    2.0 * noise(patch_across * 0.5 + 37.0, patch_up * 0.5 + 11.0) - 1.0;
            }
            for x in 0..width {
                let (point, share) = (x / AIR_STEP, (x % AIR_STEP) as f32 / AIR_STEP as f32);
                let between = |air: &[f32]| air[point] + (air[point + 1] - air[point]) * share;
                let (rough, push) = (between(&self.rough), between(&self.push));
                let lift = self.lift[x];
                let was = self.heat_before(x as f32 - push * sway, y as f32 + rise * lift);
                let lost = COOL * dt * (CALM + ROUGH * rough);
                self.heat[y * width + x] = (was - lost).max(0.0);
            }
        }

        // Sparks: a shower on each beat, and a steady few for the treble.
        let fresh = self.beats.is_some_and(|before| sound.beats > before);
        self.beats = Some(sound.beats);
        let share = width as f32 / 100.0;
        self.owed += SPARKS_TREBLE * sound.treble * share * dt;
        if fresh {
            self.owed += SPARKS_BEAT * sound.beat * share;
        }
        // Not every throw gives a spark, so a few more are thrown than are owed.
        self.throw_sparks(self.owed as usize * 2, aspect);
        self.owed = self.owed.fract();

        // The picture: the heat as colour, and the light of the fire on the dark above it.
        let shine = 0.3 + 0.7 * sound.bass;
        for y in 0..height {
            let above = (height - 1 - y) as f32 / tall;
            let lit = scale(SHINE, shine * (1.0 - above / SHINE_REACH).max(0.0).powi(2));
            let row = &mut canvas.pixels_mut()[y * width..(y + 1) * width];
            for (pixel, &heat) in row.iter_mut().zip(&self.heat[y * width..]) {
                let shade = (heat / HOTTEST * (SHADES - 1) as f32) as usize;
                let flame = self.shades[shade.min(SHADES - 1)];
                *pixel = [0, 1, 2].map(|part| flame[part] + lit[part]);
            }
        }

        let slowed = keep(dt, SPARK_SLOWS);
        for spark in &mut self.sparks {
            let from = (spark.x, spark.y);
            spark.x += spark.across * dt;
            spark.y -= spark.up * dt;
            spark.across *= slowed;
            spark.up *= slowed;
            spark.glow -= spark.fade * dt;
            if spark.glow > 0.0 {
                let colour = GLOW.at(0.3 + 0.6 * spark.glow);
                canvas.line(from, (spark.x, spark.y), colour);
            }
        }
        self.sparks
            .retain(|spark| spark.glow > 0.0 && spark.y > -1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;
    use crate::effects::testing::busy_sound;

    fn burn(fire: &mut Fire, sound: &Analysis, frames: usize, dt: f32) -> Canvas {
        let mut canvas = Canvas::new(200, 100);
        for _ in 0..frames {
            let scene = Scene {
                dt,
                sound,
                pixel_aspect: 0.75,
            };
            fire.draw(&mut canvas, &scene);
        }
        canvas
    }

    /// How many rows of the given columns are hot, on average.
    fn flame_height(fire: &Fire, columns: std::ops::Range<usize>) -> f32 {
        let hot: usize = columns
            .clone()
            .map(|x| {
                (0..fire.height)
                    .filter(|y| fire.heat[y * fire.width + x] > 0.1)
                    .count()
            })
            .sum();
        hot as f32 / columns.len() as f32
    }

    /// A sound that does nothing but hold its bands where they are.
    fn steady(bands: impl Fn(usize) -> f32) -> Analysis {
        let mut sound = busy_sound();
        for (band, level) in sound.bands.iter_mut().enumerate() {
            *level = bands(band);
        }
        (sound.bass, sound.mid, sound.treble, sound.beat) = (0.0, 0.0, 0.0, 0.0);
        sound
    }

    #[test]
    fn the_flames_stand_taller_over_a_louder_band() {
        let bands = busy_sound().bands.len();
        // The low bands burn in the middle of the picture and the high ones at its sides.
        let heights = |low: f32, high: f32| {
            let sound = steady(|band| if band < bands / 2 { low } else { high });
            let mut fire = Fire::default();
            burn(&mut fire, &sound, 120, 1.0 / 60.0);
            let sides = (flame_height(&fire, 5..45) + flame_height(&fire, 155..195)) / 2.0;
            (flame_height(&fire, 60..140), sides)
        };
        let (middle, sides) = heights(0.7, 0.1);
        assert!(sides > 3.0, "the quiet sides burn {sides} rows high");
        assert!(
            middle > 2.0 * sides,
            "{middle} rows over loud low notes, {sides} over quiet high ones"
        );
        assert!((35.0..90.0).contains(&middle), "{middle} rows");
        let (middle, sides) = heights(0.1, 0.7);
        assert!(
            sides > 2.0 * middle,
            "{sides} rows over loud high notes, {middle} over quiet low ones"
        );
    }

    #[test]
    fn the_fire_is_hottest_at_the_bottom_and_bright_there() {
        let sound = steady(|_| 0.9);
        let mut fire = Fire::default();
        let canvas = burn(&mut fire, &sound, 120, 1.0 / 60.0);
        let row_light = |y: usize| -> f32 {
            canvas.pixels()[y * 200..(y + 1) * 200]
                .iter()
                .flatten()
                .sum()
        };
        assert!(row_light(99) > row_light(60));
        assert!(row_light(60) > row_light(20));
        // At the bottom a loud band is orange to yellow: full red, and green well up.
        let (red, green): (f32, f32) = canvas.pixels()[99 * 200..]
            .iter()
            .fold((0.0, 0.0), |sum, pixel| {
                (sum.0 + pixel[0], sum.1 + pixel[1])
            });
        assert!(
            red / 200.0 > 0.95 && green / 200.0 > 0.35,
            "red {red}, green {green}"
        );
    }

    #[test]
    fn the_fire_dies_down_to_low_flames_in_silence() {
        let mut fire = Fire::default();
        burn(&mut fire, &steady(|_| 0.9), 60, 1.0 / 60.0);
        assert!(flame_height(&fire, 0..200) > 40.0);
        burn(&mut fire, &steady(|_| 0.0), 120, 1.0 / 60.0);
        let height = flame_height(&fire, 0..200);
        assert!(
            (0.5..15.0).contains(&height),
            "{height} rows burn in silence"
        );
    }

    #[test]
    fn the_fire_is_as_tall_at_any_frame_rate() {
        let sound = steady(|_| 0.7);
        let height_at = |rate: usize| {
            let mut fire = Fire::default();
            burn(&mut fire, &sound, rate * 2, 1.0 / rate as f32);
            flame_height(&fire, 0..200)
        };
        let (slow, usual, fast) = (height_at(24), height_at(60), height_at(144));
        assert!(
            (slow / usual - 1.0).abs() < 0.15 && (fast / usual - 1.0).abs() < 0.15,
            "{slow} rows at 24 a second, {usual} at 60, {fast} at 144"
        );
    }

    #[test]
    fn a_beat_throws_sparks_and_they_burn_out() {
        let mut sound = steady(|_| 0.8);
        let mut fire = Fire::default();
        burn(&mut fire, &sound, 30, 1.0 / 60.0);
        assert!(fire.sparks.is_empty(), "sparks with no beat and no treble");

        (sound.beat, sound.beats) = (1.0, sound.beats + 1);
        burn(&mut fire, &sound, 1, 1.0 / 60.0);
        let thrown = fire.sparks.len();
        assert!(thrown >= 10, "{thrown} sparks from a full beat");
        // The beat is counted once, however long its pulse lasts.
        burn(&mut fire, &sound, 5, 1.0 / 60.0);
        assert!(fire.sparks.len() <= thrown);

        sound.beat = 0.0;
        burn(&mut fire, &sound, 120, 1.0 / 60.0);
        assert!(fire.sparks.is_empty(), "sparks that never go out");
    }

    #[test]
    fn treble_keeps_a_few_sparks_flying() {
        let mut sound = steady(|_| 0.8);
        sound.treble = 1.0;
        let mut fire = Fire::default();
        burn(&mut fire, &sound, 120, 1.0 / 60.0);
        assert!((3..MOST_SPARKS).contains(&fire.sparks.len()));
    }
}
