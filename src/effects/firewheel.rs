//! A ring of fire. A dark disc stands in the middle of the picture, as in the ring, and where
//! the ring has bars this has flames. They burn outward all round the disc, each band of the
//! spectrum fuelling the flames over its place on the rim: the low notes at the bottom and
//! the high ones at the top, the same on both sides. The disc swells with the bass and holds
//! the waveform as a ring of its own, and the fire goes out and in with it. Beats and treble
//! throw sparks out of it.
//!
//! The colours are those of the fire, turned round the colour wheel, and it is the music
//! that turns the wheel: as fast as the music is intense and hard, more slowly for a quiet
//! passage or a calm piece, and in silence not at all. Every beat kicks the colours on for a
//! moment as well. A colour starts out at the disc and is carried outward with the flames,
//! so a beat shows as a ring of another colour that runs out through the fire.
//!
//! The fire is worked out as the one along the bottom of the picture is, on a grid that is
//! bent round the disc: a column of the grid is a direction outward from the middle, and a
//! row of it is a distance from the rim.

use std::f32::consts::TAU;
use std::sync::LazyLock;

use super::fire::{GLOW, HOTTEST, stretched};
use super::ring::wave_at;
use super::{Effect, NOISE_PERIOD, Random, Scene, keep, noise_round};
use crate::analysis::Analysis;
use crate::canvas::{BLACK, Canvas, Rgb, hsv, scale};

/// Everything here is measured against the reach of the picture: how far it is from the
/// middle of the picture to its top, or to its side where the side is nearer. In a picture
/// that is wider than high, as a terminal mostly is, that is the way to the top.
///
/// The disc, in shares of the reach: how big it is at rest, and what full bass and a full
/// beat add.
const DISC: f32 = 0.30;
const DISC_BASS: f32 = 0.05;
const DISC_BEAT: f32 = 0.04;

/// A row of the grid is a pixel deep. A column is this many pixels wide where it is as far
/// from the middle as the reach of the picture, and narrower the nearer the middle.
const COLUMN: f32 = 1.0;

/// How far out from the rim the grid reaches, and how much of it is out of sight under the
/// disc, both as shares of the reach. The bed of the fire is striped with patches
/// of fuel, and by the rim the flames have run together.
const FAR: f32 = 1.2;
const SUNK: f32 = 0.08;

/// A flame that got to the far end of the grid would be cut off there, so the air is cold
/// far out. From this far beyond the rim, as a share of the reach, a flame loses
/// more heat the further it gets, and at the far end this much more each second.
const COLD_FROM: f32 = 0.8;
const COLD: f32 = 20.0;

/// The notes do not keep their places on the rim. How fast they go round the disc, in turns
/// each second: at rest, and what full middle adds.
const SPIN: f32 = 0.01;
const SPIN_MID: f32 = 0.05;

/// How fast the flames fly outward, in shares of the reach each second: at rest,
/// and what full bass and a full beat add.
const RISE: f32 = 2.4;
const RISE_BASS: f32 = 0.5;
const RISE_BEAT: f32 = 0.6;

/// The flames over one place fly faster than those over another, by this share of their
/// speed either way, which breaks up the edge of a sudden loud note. How many stretches of
/// even speed there are round the disc, and how many pass a place each second.
const LIFT_UNEVEN: f32 = 0.3;
const LIFTS: i32 = 28;
const LIFT_CHANGE: f32 = 1.2;

/// Heat the flames lose each second on their way out. A band at full level starts with a
/// heat of 1, so its flames burn for `1 / COOL` seconds at most, and get no more than
/// `RISE / COOL` of the reach in that time. They get less far than that, since
/// their heat thins as well.
const COOL: f32 = 2.1;

/// A ring further out is a longer one, and the heat that reaches it has more room to fill.
/// Heat that only kept its flames from one row to the next would make more fire of them the
/// further they got, and they would come out as fat fingers. So it thins on the way: as
/// one over the distance from the middle, to this power.
const THIN: f32 = 0.6;

/// How far heat spreads sideways in a second, as a share of the reach. This is what
/// narrows a flame to a point: its edges give their heat to the cold beside them.
const SPREAD: f32 = 0.06;

/// The most times in a picture that heat is handed on to the cells beside it.
const MOST_PASSES: f32 = 4.0;

/// How uneven the cooling is from place to place, which is what tears the flames into
/// tongues: the least of it as a share of `COOL`, and how much more there is where the air
/// is roughest.
const CALM: f32 = 0.6;
const ROUGH: f32 = 0.8;

/// The rough patches in the air: how many of them there are round the disc, an even number,
/// and how long one is on the way out, as a share of the reach.
const GRAINS: i32 = 56;
const GRAIN_LONG: f32 = 0.25;

/// How many patches of rough air fly by before all of the air is as it was. The pattern that
/// pushes the flames is twice as coarse as the rough patches, so it takes twice as long as
/// they do to come round.
const AIR_REPEATS: f32 = 2.0 * NOISE_PERIOD as f32;

/// How fast the air pushes the flames sideways at most, in shares of the reach each
/// second, the share of that it pushes with at the rim, and how far out from the rim it
/// pushes with all of it.
const SWAY: f32 = 0.7;
const SWAY_LOW: f32 = 0.25;
const SWAY_FULL: f32 = 0.6;

/// The fuel there is with no sound at all: enough for low flames all round the disc.
const EMBERS: f32 = 0.24;

/// How much the fuel flickers from one place to the next, as a share of itself either way,
/// how many patches of even fuel there are round the disc, and how many pass a place each
/// second.
const UNEVEN: f32 = 0.55;
const PATCHES: i32 = 48;
const FLICKER: f32 = 12.0;

/// Fuel a full beat adds for a moment, as a share of what is there.
const PUFF: f32 = 0.35;

/// How long the fire over a place takes to follow its fuel, in seconds: the quickest places
/// and the slowest. Then how many stretches of even pace there are round the disc, and how
/// many times a second a place changes its pace.
const CATCH_QUICK: f32 = 0.04;
const CATCH_SLOW: f32 = 0.22;
const PACES: i32 = 13;
const CATCH_CHANGE: f32 = 0.6;

/// The air is worked out at every so many columns and blended between them.
const AIR_STEP: usize = 4;

/// How fast the colours turn round the colour wheel when the music is as intense as it has
/// been of late and as hard as music gets, in turns each second. They turn as fast as the
/// music is both: half as fast where it is half as intense, half as fast again for a piece
/// half as hard, and not at all in silence.
const TURN: f32 = 0.12;

/// How far a full beat kicks the colours on, in turns of the wheel, for as long as its pulse
/// lasts. They fall back as it fades: a kick does not turn the wheel.
const KICK: f32 = 0.12;

/// Seconds the colours at the disc take to follow a kick most of the way. A kick that came
/// all at once would run out through the fire as a hard edge.
const SOFT: f32 = 0.05;

/// The table of colours: how many turns of the wheel it is worked out for, a power of two,
/// and the steps of heat for each.
const HUES: usize = 256;
const SHADES: usize = 256;

/// The light the fire throws on the dark around it, as the heat that glows as brightly, and
/// how far out from the rim it gets, as a share of the reach.
const SHINE: f32 = 0.11;
const SHINE_REACH: f32 = 0.8;

/// The waveform inside the disc: how far out its ring lies as a share of the disc, how far
/// the wave pushes it in and out as a share of that, and how thick its line is, in pixels.
const WAVE: f32 = 0.6;
const SWING: f32 = 0.45;
const LINE: f32 = 1.1;

/// How bright the lines of the disc are: at rest, and what a full beat adds. And how bright
/// the edge of the disc is against the ring of the waveform.
const LIT: f32 = 0.85;
const LIT_BEAT: f32 = 0.4;
const EDGE: f32 = 0.6;

/// How brightly the disc glows in its middle at full bass, and the heat whose colour it
/// glows in.
const HEART: f32 = 0.4;
const HEART_HEAT: f32 = 0.45;

/// Sparks a full beat throws out, and sparks full treble throws out each second, where the
/// reach is fifty pixels: twice as many where it is a hundred. And the most there can be at
/// once.
const SPARKS_BEAT: f32 = 30.0;
const SPARKS_TREBLE: f32 = 20.0;
const MOST_SPARKS: usize = 600;

/// How far out in the flames a spark can start, as a share of the reach. Then how
/// fast the fastest spark flies outward and drifts sideways, in the same measure each
/// second. Then how long the longest-lived one glows, and how long a spark takes to lose
/// most of its speed, both in seconds.
const SPARK_FROM: f32 = 0.25;
const SPARK_FLY: f32 = 2.0;
const SPARK_DRIFT: f32 = 0.3;
const SPARK_LIFE: f32 = 1.1;
const SPARK_SLOWS: f32 = 1.0;

/// A spark is drawn as a streak: the way it came in this many seconds.
const SPARK_TAIL: f32 = 0.045;

/// The colours of the fire for every turn of the wheel: `HUES` rows of `SHADES` colours,
/// from no heat to the hottest there is a colour for. The first row is the fire's own.
static FLAME: LazyLock<Vec<Rgb>> = LazyLock::new(|| {
    let own: Vec<(f32, f32, f32)> = (0..SHADES)
        .map(|shade| apart(GLOW.at(shade as f32 / (SHADES - 1) as f32 * HOTTEST)))
        .collect();
    (0..HUES)
        .flat_map(|turn| {
            let turned = turn as f32 / HUES as f32;
            own.iter().map(move |&(hue, saturation, value)| {
                // A blue is far darker to the eye than a red that is as strong. Where the
                // turned colour is the darker of the two, white makes up what it lacks.
                let unturned = hsv(hue, saturation, value);
                let colour = hsv(hue + turned, saturation, value);
                let lacking = (light_of(unturned) - light_of(colour)).max(0.0);
                colour.map(|part| part + lacking)
            })
        })
        .collect()
});

/// How light a colour is to the eye, which sees green best and blue worst.
fn light_of(colour: Rgb) -> f32 {
    0.2126 * colour[0] + 0.7152 * colour[1] + 0.0722 * colour[2]
}

/// A colour taken apart into hue, saturation and brightness: what [`hsv`] puts together.
fn apart(colour: Rgb) -> (f32, f32, f32) {
    let [red, green, blue] = colour;
    let most = red.max(green).max(blue);
    let spread = most - red.min(green).min(blue);
    if most <= 0.0 || spread <= 0.0 {
        return (0.0, 0.0, most.max(0.0));
    }
    // From one pure colour to the next is a sixth of a turn.
    let sixths = if most == red {
        (green - blue) / spread
    } else if most == green {
        2.0 + (blue - red) / spread
    } else {
        4.0 + (red - green) / spread
    };
    (sixths.rem_euclid(6.0) / 6.0, spread / most, most)
}

/// Where in the table the colours begin for a wheel turned this far, in turns.
fn tone_of(turned: f32) -> usize {
    // Cutting off the high bits wraps the turns round, below zero as well as above.
    ((turned * HUES as f32).floor() as i32 as usize & (HUES - 1)) * SHADES
}

/// The step of a row of the table that has the colour of a heat.
fn shade_of(heat: f32) -> usize {
    ((heat / HOTTEST * (SHADES - 1) as f32) as usize).min(SHADES - 1)
}

/// The note that has its place `round` turns from the bottom of the disc, once the notes
/// have gone `spun` turns round it: from 0 for the lowest to 1 for the highest. The notes
/// run up one side of the disc and down the other, so that both sides are alike and there
/// is no place where the highest note stands beside the lowest.
fn note_at(round: f32, spun: f32) -> f32 {
    let turn = (round + spun).rem_euclid(1.0);
    1.0 - (2.0 * turn - 1.0).abs()
}

/// The air at a place: how rough it is, from 0 to 1, and which way it pushes the flames
/// there, from 1 for with the columns to -1 for against them. The place is `round` turns
/// from the bottom of the disc, and `along` patches of rough air out from where the patches
/// begin.
fn air(round: f32, along: f32) -> (f32, f32) {
    let rough = stretched(noise_round(round * GRAINS as f32, along, GRAINS));
    // A second, wider pattern pushes the flames about.
    let push = noise_round(round * (GRAINS / 2) as f32, along * 0.5 + 11.0, GRAINS / 2);
    (rough, 2.0 * push - 1.0)
}

/// Where a pixel is, as seen from the middle of the picture.
#[derive(Clone, Copy)]
struct Place {
    /// How far out, as a share of the reach of the picture.
    out: f32,
    /// How far round from the bottom, in turns.
    round: f32,
}

struct Spark {
    /// Where it is, in pixels.
    x: f32,
    y: f32,
    /// How fast it moves, in pixels each second: to the right, and downward.
    across: f32,
    down: f32,
    /// What is left of its glow, from 1 down to nothing, and the glow it loses each second.
    glow: f32,
    fade: f32,
    /// Where in the table the colours begin that the fire had when it was thrown.
    tone: usize,
}

pub struct Firewheel {
    /// The size and pixel shape everything below was laid out for.
    laid_out: (usize, usize, f32),
    places: Vec<Place>,
    /// The reach of the picture: pixels from its middle to its top, or to its side where
    /// that is nearer, counted in pixels as high as a pixel is.
    reach: f32,
    /// Columns of the grid round the disc, and rows of it outward. The innermost row comes
    /// first.
    around: usize,
    rows: usize,
    /// Rows that are out of sight under the disc.
    sunk: f32,
    /// How hot each cell is, row after row. Nothing is 0, and the bed of the fire under a
    /// band at full level is 1.
    heat: Vec<f32>,
    /// The heat one picture earlier.
    before: Vec<f32>,
    /// The fuel under each column.
    fuel: Vec<f32>,
    /// How fast the flames of each column fly, as a share of the usual speed.
    lift: Vec<f32>,
    /// How wide a column is in each row, in pixels.
    wide: Vec<f32>,
    /// The heat a flame loses each second in each row to the cold far out.
    cold: Vec<f32>,
    /// The share of its heat that a flame keeps on its way into each row, for the room it
    /// has to fill there. Worked out for every picture.
    thin: Vec<f32>,
    /// How rough the air is along the row being worked on, and which way it pushes: one
    /// number for every `AIR_STEP` columns, and the first of them again at the end.
    rough: Vec<f32>,
    push: Vec<f32>,
    /// Room to work in while heat spreads along a row.
    spare: Vec<f32>,
    /// How far the colour wheel is turned for each row, in turns. It is what the wheel
    /// showed at the disc when the flames of that row set out.
    turns: Vec<f32>,
    /// For the picture being painted: where in the table the colours of each row begin, and
    /// the heat that the glow about the fire adds there.
    tones: Vec<(usize, f32)>,
    /// How far the wheel has turned, and what it shows at the disc, which a kick puts ahead
    /// of that for a moment. Both in turns.
    turned: f32,
    shown: f32,
    /// How far round the disc the notes have gone, in turns.
    spun: f32,
    /// How far the rough air has flown outward, in patches of it.
    risen: f32,
    /// How far three things that change with time have run, each in patches of its own
    /// noise: the flicker of the fuel, the pace of the columns, and their speed.
    flicker: f32,
    pace: f32,
    lifting: f32,
    sparks: Vec<Spark>,
    /// Sparks owed so far: less than one.
    owed: f32,
    /// The count of beats when the last picture was drawn.
    beats: Option<u64>,
    random: Random,
}

impl Default for Firewheel {
    fn default() -> Self {
        Self {
            laid_out: (0, 0, 0.0),
            places: Vec::new(),
            reach: 1.0,
            around: 0,
            rows: 0,
            sunk: 0.0,
            heat: Vec::new(),
            before: Vec::new(),
            fuel: Vec::new(),
            lift: Vec::new(),
            wide: Vec::new(),
            cold: Vec::new(),
            thin: Vec::new(),
            rough: Vec::new(),
            push: Vec::new(),
            spare: Vec::new(),
            turns: Vec::new(),
            tones: Vec::new(),
            turned: 0.0,
            shown: 0.0,
            spun: 0.0,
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

impl Firewheel {
    /// Work out where each pixel is, and lay out a grid for a picture of this size, with no
    /// fire on it.
    fn lay_out(&mut self, width: usize, height: usize, aspect: f32) {
        self.laid_out = (width, height, aspect);
        let centre = ((width - 1) as f32 / 2.0, (height - 1) as f32 / 2.0);
        // A picture that is higher than wide, as in a narrow pane of a terminal, is measured
        // by its width, so that as much of the fire fits into it as into a wide one.
        let reach = (height as f32 / 2.0)
            .min(width as f32 * aspect / 2.0)
            .max(1.0);
        self.reach = reach;
        self.places.clear();
        let mut furthest = 0.0f32;
        for y in 0..height {
            for x in 0..width {
                let (across, down) = ((x as f32 - centre.0) * aspect, y as f32 - centre.1);
                let out = across.hypot(down) / reach;
                furthest = furthest.max(out);
                self.places.push(Place {
                    out,
                    round: (across.atan2(down) / TAU).rem_euclid(1.0),
                });
            }
        }

        // No more of the grid is kept than can be seen: it ends at the corners of the
        // picture, if they are nearer than its far end.
        let far = FAR.min(furthest - DISC).max(0.0);
        self.sunk = SUNK * reach;
        self.rows = (self.sunk + far * reach).ceil() as usize + 2;
        self.around = ((TAU * reach / COLUMN).ceil() as usize)
            .max(2 * AIR_STEP)
            .next_multiple_of(AIR_STEP);
        let (around, rows, sunk) = (self.around, self.rows, self.sunk);
        self.heat = vec![0.0; around * rows];
        self.before = vec![0.0; around * rows];
        self.fuel = vec![0.0; around];
        self.lift = vec![1.0; around];
        self.wide = (0..rows)
            .map(|row| TAU * (DISC * reach + row as f32 - sunk).max(1.0) / around as f32)
            .collect();
        self.cold = (0..rows)
            .map(|row| {
                let beyond = (row as f32 - sunk) / reach;
                COLD * ((beyond - COLD_FROM) / (FAR - COLD_FROM))
                    .clamp(0.0, 1.0)
                    .powi(2)
            })
            .collect();
        self.thin = vec![1.0; rows];
        self.rough = vec![0.0; around / AIR_STEP + 1];
        self.push = vec![0.0; around / AIR_STEP + 1];
        self.spare = vec![0.0; around + 2];
        self.turns = vec![self.shown; rows];
        self.sparks.clear();
    }

    /// The heat one picture ago at a place that may lie between cells. Round the disc the
    /// grid has no end. Under its innermost row lies the bed of the fire, as hot as its
    /// fuel, and beyond its outermost there is none.
    fn heat_before(&self, column: f32, row: f32) -> f32 {
        let (around, rows) = (self.around, self.rows);
        // No place asked for is a whole turn or more off the grid.
        let column = if column < 0.0 {
            column + around as f32
        } else if column >= around as f32 {
            column - around as f32
        } else {
            column
        };
        let left = (column as usize).min(around - 1);
        let right = if left + 1 == around { 0 } else { left + 1 };
        let right_share = column - left as f32;
        let inner = row.floor();
        let outer_share = row - inner;
        let at = |column: usize, row: f32| {
            if row < 0.0 {
                self.fuel[column]
            } else if row >= rows as f32 {
                0.0
            } else {
                self.before[row as usize * around + column]
            }
        };
        let near = at(left, inner) + (at(right, inner) - at(left, inner)) * right_share;
        let far =
            at(left, inner + 1.0) + (at(right, inner + 1.0) - at(left, inner + 1.0)) * right_share;
        near + (far - near) * outer_share
    }

    /// Let the heat of the last picture spread sideways for `dt` seconds.
    fn spread(&mut self, dt: f32) {
        let (around, rows) = (self.around, self.rows);
        // How far it spreads in a row, as the square of a distance in columns. The columns
        // are narrowest in the innermost row, so that is where it gets furthest.
        let reach = SPREAD * self.reach;
        let spread_in = |wide: f32| (reach / wide).powi(2) * dt;
        // One pass moves a share of each cell's heat to the cell on either side, which
        // spreads it by twice that share. No more than a quarter can go either way in one
        // pass without leaving a comb in the picture.
        let passes = (spread_in(self.wide[0]) / 0.5)
            .ceil()
            .clamp(1.0, MOST_PASSES);
        for row in 0..rows {
            let share = (spread_in(self.wide[row]) / passes / 2.0).min(0.25);
            let cells = &mut self.before[row * around..(row + 1) * around];
            for _ in 0..passes as usize {
                // The row as it was, with the cell from its other end at each end of it.
                self.spare[1..=around].copy_from_slice(cells);
                self.spare[0] = cells[around - 1];
                self.spare[around + 1] = cells[0];
                for (cell, three) in cells.iter_mut().zip(self.spare.windows(3)) {
                    *cell += share * (three[0] + three[2] - 2.0 * three[1]);
                }
            }
        }
    }

    /// Feed the fire and let it burn for `dt` seconds. Says how far the flames flew in that
    /// time, in rows of the grid.
    fn burn(&mut self, sound: &Analysis, dt: f32) -> f32 {
        let (around, rows, reach) = (self.around, self.rows, self.reach);
        // Places in the noise are wrapped round where it repeats, so that they never grow
        // too big to be exact.
        let period = NOISE_PERIOD as f32;
        self.flicker = (self.flicker + dt * FLICKER).rem_euclid(period);
        self.pace = (self.pace + dt * CATCH_CHANGE).rem_euclid(period);
        self.lifting = (self.lifting + dt * LIFT_CHANGE).rem_euclid(period);
        self.spun = (self.spun + dt * (SPIN + SPIN_MID * sound.mid)).rem_euclid(1.0);

        // The fuel under each column: the level of its band, flickering from place to place.
        let puff = 1.0 + PUFF * sound.beat;
        for column in 0..around {
            let round = column as f32 / around as f32;
            let level = sound.band_at(note_at(round, self.spun));
            let patch = stretched(noise_round(round * PATCHES as f32, self.flicker, PATCHES));
            let uneven = 1.0 + UNEVEN * (2.0 * patch - 1.0);
            let wanted = (EMBERS + (1.0 - EMBERS) * level) * uneven * puff;
            // How quick this column is changes from place to place, and slowly with time.
            let slow = stretched(noise_round(round * PACES as f32, self.pace + 61.0, PACES));
            let catch_up = CATCH_QUICK + (CATCH_SLOW - CATCH_QUICK) * slow;
            self.fuel[column] += (wanted - self.fuel[column]) * (1.0 - keep(dt, catch_up));

            let fast = stretched(noise_round(round * LIFTS as f32, self.lifting + 5.0, LIFTS));
            self.lift[column] = 1.0 + LIFT_UNEVEN * (2.0 * fast - 1.0);
        }

        // Every cell takes its heat from the one that was nearer the disc a moment ago,
        // pushed a little sideways, and loses some. It loses more where the air is rough,
        // and the rough patches fly out with the flames, so a tongue of flame keeps its
        // shape on the way.
        let rise = reach * dt * (RISE + RISE_BASS * sound.bass + RISE_BEAT * sound.beat);
        let grain_long = reach * GRAIN_LONG;
        self.risen = (self.risen + rise / grain_long).rem_euclid(AIR_REPEATS);
        std::mem::swap(&mut self.heat, &mut self.before);
        self.spread(dt);
        // How far each row is from the middle, in pixels. The first is where the bed lies.
        let bed = (DISC * reach - self.sunk).max(1.0);
        for (row, thin) in self.thin.iter_mut().enumerate() {
            let from = (row as f32 - rise).max(0.0);
            *thin = ((bed + from) / (bed + row as f32)).powf(THIN);
        }
        let points = around / AIR_STEP;
        for row in 0..rows {
            let beyond = (row as f32 - self.sunk) / reach;
            let hard = SWAY_LOW + (1.0 - SWAY_LOW) * (beyond / SWAY_FULL).clamp(0.0, 1.0);
            // In columns, and never as much as half the way round.
            let sway = (SWAY * hard * reach * dt / self.wide[row]).min(around as f32 / 2.0);
            let along = row as f32 / grain_long - self.risen;
            let cold = self.cold[row] * dt;
            for point in 0..points {
                (self.rough[point], self.push[point]) = air(point as f32 / points as f32, along);
            }
            self.rough[points] = self.rough[0];
            self.push[points] = self.push[0];
            for column in 0..around {
                let (point, share) = (
                    column / AIR_STEP,
                    (column % AIR_STEP) as f32 / AIR_STEP as f32,
                );
                let between = |air: &[f32]| air[point] + (air[point + 1] - air[point]) * share;
                let (rough, push) = (between(&self.rough), between(&self.push));
                let was = self.heat_before(
                    column as f32 - push * sway,
                    row as f32 - rise * self.lift[column],
                );
                let lost = COOL * dt * (CALM + ROUGH * rough) + cold;
                self.heat[row * around + column] = (was * self.thin[row] - lost).max(0.0);
            }
        }
        rise
    }

    /// Turn the colour wheel on for `dt` seconds, and carry the colours of every row
    /// outward by `rise` rows, as the flames that have them were carried.
    fn turn_colours(&mut self, sound: &Analysis, dt: f32, rise: f32) {
        let pace = sound.intensity.clamp(0.0, 1.0) * sound.hardness.clamp(0.0, 1.0);
        self.turned += dt * TURN * pace;
        // Once the wheel has gone all the way round, a turn is taken off everywhere, so
        // that none of the numbers grows too big to be exact.
        if self.turned >= 1.0 {
            self.turned -= 1.0;
            self.shown -= 1.0;
            for turned in &mut self.turns {
                *turned -= 1.0;
            }
        }
        let wanted = self.turned + KICK * sound.beat;
        self.shown += (wanted - self.shown) * (1.0 - keep(dt, SOFT));

        // From the outermost row inward, so that each row is read before it is written.
        // Under the innermost lies the bed of the fire, which has the colours of the disc.
        let last = self.rows - 1;
        for row in (0..self.rows).rev() {
            let from = row as f32 - rise;
            let inner = from.floor();
            let at = |row: f32| {
                if row < 0.0 {
                    self.shown
                } else {
                    self.turns[(row as usize).min(last)]
                }
            };
            self.turns[row] = at(inner) + (at(inner + 1.0) - at(inner)) * (from - inner);
        }
    }

    /// Throw up to `count` sparks out of the fire about a disc of this size. More of them
    /// come from where it burns strongly.
    fn throw_sparks(&mut self, count: usize, disc: f32, aspect: f32, centre: (f32, f32)) {
        let reach = self.reach;
        let tone = tone_of(self.shown);
        for _ in 0..count {
            if self.sparks.len() >= MOST_SPARKS {
                break;
            }
            let column = ((self.random.roll() * self.around as f32) as usize).min(self.around - 1);
            let fuel = self.fuel[column];
            if self.random.roll() > fuel {
                continue;
            }
            // Which way is outward for it, to the right and downward.
            let (sin, cos) = (column as f32 / self.around as f32 * TAU).sin_cos();
            let out = (disc + self.random.roll() * fuel.min(1.0) * SPARK_FROM) * reach;
            let fly = self.random.between(0.5, 1.0) * SPARK_FLY * reach;
            let drift = self.random.between(-1.0, 1.0) * SPARK_DRIFT * reach;
            self.sparks.push(Spark {
                x: centre.0 + out * sin / aspect,
                y: centre.1 + out * cos,
                across: (fly * sin + drift * cos) / aspect,
                down: fly * cos - drift * sin,
                glow: 1.0,
                fade: 1.0 / (self.random.between(0.4, 1.0) * SPARK_LIFE),
                tone,
            });
        }
    }

    /// Paint the picture: the fire by its heat, each row in its own colours, and the disc
    /// over the middle of it.
    fn show(&mut self, canvas: &mut Canvas, sound: &Analysis, disc: f32) {
        let (around, rows, reach, sunk) = (self.around, self.rows, self.reach, self.sunk);
        let flame = &*FLAME;
        let shine = SHINE * (0.3 + 0.7 * sound.bass);
        self.tones.clear();
        self.tones
            .extend(self.turns.iter().enumerate().map(|(row, &turned)| {
                let beyond = ((row as f32 - sunk) / reach).max(0.0);
                let glow = shine * (1.0 - beyond / SHINE_REACH).max(0.0).powi(2);
                (tone_of(turned), glow)
            }));

        // The disc has the colours the fire has at its rim.
        let rim = self.tones[(sunk as usize).min(rows - 1)].0;
        let line_colour = scale(flame[rim + SHADES - 1], LIT + LIT_BEAT * sound.beat);
        let heart = scale(flame[rim + shade_of(HEART_HEAT)], HEART * sound.bass);

        let far_end = (rows - 1) as f32;
        for (pixel, place) in canvas.pixels_mut().iter_mut().zip(&self.places) {
            if place.out < disc {
                let middle = 1.0 - place.out / disc;
                let up = note_at(place.round, self.spun);
                let wave = disc * WAVE * (1.0 + SWING * wave_at(sound, up));
                let line = (1.0 - (place.out - wave).abs() * reach / LINE).max(0.0);
                let edge = (1.0 - (disc - place.out) * reach / LINE).max(0.0);
                let lines = (line + edge * EDGE).min(1.0);
                *pixel =
                    [0, 1, 2].map(|part| heart[part] * middle * middle + line_colour[part] * lines);
                continue;
            }
            // Where the pixel lies in the grid, which goes out and in with the disc.
            let outward = (place.out - disc) * reach + sunk;
            if outward >= far_end {
                *pixel = BLACK;
                continue;
            }
            let row = outward as usize;
            let across = place.round * around as f32;
            let left = (across as usize).min(around - 1);
            let right = if left + 1 == around { 0 } else { left + 1 };
            let right_share = across - left as f32;
            let (near, far) = (row * around, (row + 1) * around);
            let inner = self.heat[near + left]
                + (self.heat[near + right] - self.heat[near + left]) * right_share;
            let outer = self.heat[far + left]
                + (self.heat[far + right] - self.heat[far + left]) * right_share;
            let heat = inner + (outer - inner) * (outward - row as f32);
            let (tone, glow) = self.tones[row];
            *pixel = flame[tone + shade_of(heat + glow)];
        }
    }
}

impl Effect for Firewheel {
    fn name(&self) -> &'static str {
        "firewheel"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        if self.laid_out != (width, height, scene.pixel_aspect) {
            self.lay_out(width, height, scene.pixel_aspect);
        }
        let (sound, dt, aspect) = (scene.sound, scene.dt, scene.pixel_aspect);
        let fresh = self.beats.is_some_and(|before| sound.beats > before);
        self.beats = Some(sound.beats);
        let disc = DISC + DISC_BASS * sound.bass + DISC_BEAT * sound.beat;

        let rise = self.burn(sound, dt);
        self.turn_colours(sound, dt, rise);
        self.show(canvas, sound, disc);

        // Sparks: a shower on each beat, and a steady few for the treble.
        let share = self.reach / 50.0;
        self.owed += SPARKS_TREBLE * sound.treble * share * dt;
        if fresh {
            self.owed += SPARKS_BEAT * sound.beat * share;
        }
        // Not every throw gives a spark, so a few more are thrown than are owed.
        let centre = ((width - 1) as f32 / 2.0, (height - 1) as f32 / 2.0);
        self.throw_sparks(self.owed as usize * 2, disc, aspect, centre);
        self.owed = self.owed.fract();

        let slowed = keep(dt, SPARK_SLOWS);
        let flame = &*FLAME;
        for spark in &mut self.sparks {
            spark.x += spark.across * dt;
            spark.y += spark.down * dt;
            spark.across *= slowed;
            spark.down *= slowed;
            spark.glow -= spark.fade * dt;
            if spark.glow > 0.0 {
                let colour = flame[spark.tone + shade_of(0.3 + 0.6 * spark.glow)];
                let from = (
                    spark.x - spark.across * SPARK_TAIL,
                    spark.y - spark.down * SPARK_TAIL,
                );
                canvas.line(from, (spark.x, spark.y), colour);
            }
        }
        let (wide, tall) = (width as f32, height as f32);
        self.sparks.retain(|spark| {
            spark.glow > 0.0 && spark.x > -1.0 && spark.x < wide && spark.y > -1.0 && spark.y < tall
        });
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

    /// A sound with a flat wave that does nothing but hold its bands where they are. It is
    /// neither intense nor hard, so the colour wheel stands still.
    fn steady(bands: impl Fn(usize) -> f32) -> Analysis {
        let mut sound = busy_sound();
        for (band, level) in sound.bands.iter_mut().enumerate() {
            *level = bands(band);
        }
        sound.peaks.fill(0.0);
        sound.left.fill(0.0);
        sound.right.fill(0.0);
        (sound.bass, sound.mid, sound.treble, sound.beat) = (0.0, 0.0, 0.0, 0.0);
        (sound.intensity, sound.hardness) = (0.0, 0.0);
        sound
    }

    /// Let the fire burn for some pictures of 201 pixels each way, where it is 100.5
    /// pixels from the middle to the top, and give the last of them.
    fn burn(firewheel: &mut Firewheel, sound: &Analysis, frames: usize, dt: f32) -> Canvas {
        burn_in(firewheel, sound, frames, dt, 201)
    }

    /// The same in pictures half that size, for where only the grid is looked at: it has
    /// half as many rows and columns, and takes a quarter of the time.
    fn burn_small(firewheel: &mut Firewheel, sound: &Analysis, frames: usize, dt: f32) {
        burn_in(firewheel, sound, frames, dt, 101);
    }

    fn burn_in(
        firewheel: &mut Firewheel,
        sound: &Analysis,
        frames: usize,
        dt: f32,
        size: usize,
    ) -> Canvas {
        let mut canvas = Canvas::new(size, size);
        for _ in 0..frames {
            firewheel.draw(&mut canvas, &scene(sound, dt));
        }
        canvas
    }

    /// How far the flames reach beyond the rim about a place on it, in rows of the grid:
    /// how many rows are hot there, on average over a sixteenth of the way round. The place
    /// is given in turns from the bottom of the disc.
    fn flames_at(firewheel: &Firewheel, round: f32) -> f32 {
        let around = firewheel.around;
        let wide = around / 16;
        let first = (round * around as f32) as usize + around - wide / 2;
        let hot: usize = (first..first + wide)
            .map(|column| {
                (firewheel.sunk as usize..firewheel.rows)
                    .filter(|row| firewheel.heat[row * around + column % around] > 0.1)
                    .count()
            })
            .sum();
        hot as f32 / wide as f32
    }

    /// How far the flames reach at eight places round the disc, the first of them at the
    /// bottom and the fifth at the top.
    fn flames_round(firewheel: &Firewheel) -> Vec<f32> {
        (0..8)
            .map(|eighth| flames_at(firewheel, eighth as f32 / 8.0))
            .collect()
    }

    /// The same on average over some more pictures of the small size. Flames flicker, and
    /// how far they reach in one picture says little.
    fn flames_over(
        firewheel: &mut Firewheel,
        sound: &Analysis,
        frames: usize,
        dt: f32,
    ) -> Vec<f32> {
        let mut sums = [0.0f32; 8];
        for _ in 0..frames {
            burn_small(firewheel, sound, 1, dt);
            for (sum, rows) in sums.iter_mut().zip(flames_round(firewheel)) {
                *sum += rows;
            }
        }
        sums.iter().map(|sum| sum / frames as f32).collect()
    }

    fn mean(values: &[f32]) -> f32 {
        values.iter().sum::<f32>() / values.len() as f32
    }

    fn light_at(canvas: &Canvas, x: usize, y: usize) -> f32 {
        canvas.pixels()[y * canvas.width() + x].iter().sum()
    }

    /// The colour of a ring of a picture of 201 pixels each way, on average: of the pixels
    /// that are from so many to so many pixels from the middle.
    fn ring_colour(canvas: &Canvas, from: f32, to: f32) -> Rgb {
        let (mut pixels, mut sum) = (0, [0.0f32; 3]);
        for y in 0..201 {
            for x in 0..201 {
                let out = (x as f32 - 100.0).hypot(y as f32 - 100.0);
                if out >= from && out < to {
                    let pixel = canvas.pixels()[y * 201 + x];
                    pixels += 1;
                    sum = [0, 1, 2].map(|part| sum[part] + pixel[part]);
                }
            }
        }
        sum.map(|part| part / pixels as f32)
    }

    #[test]
    fn the_flames_reach_further_over_a_louder_band() {
        let bands = busy_sound().bands.len();
        // The low bands burn at the bottom of the disc and the high ones at its top. How
        // far the flames reach about the bottom and about the top: at three places each.
        let lengths = |low: f32, high: f32| {
            let sound = steady(|band| if band < bands / 2 { low } else { high });
            let mut firewheel = Firewheel::default();
            burn_small(&mut firewheel, &sound, 30, 1.0 / 60.0);
            let round = flames_over(&mut firewheel, &sound, 30, 1.0 / 60.0);
            (
                mean(&[round[7], round[0], round[1]]),
                mean(&[round[3], round[4], round[5]]),
            )
        };
        let (bottom, top) = lengths(0.7, 0.1);
        assert!(top > 1.0, "the quiet top burns {top} rows out");
        assert!(
            bottom > 2.0 * top,
            "{bottom} rows over loud low notes, {top} over quiet high ones"
        );
        // In this picture it is 35 rows from the rim to the top edge.
        assert!((10.0..22.0).contains(&bottom), "{bottom} rows");
        let (bottom, top) = lengths(0.1, 0.7);
        assert!(
            top > 2.0 * bottom,
            "{top} rows over loud high notes, {bottom} over quiet low ones"
        );
    }

    #[test]
    fn low_notes_burn_at_the_bottom_of_the_picture_and_high_ones_at_its_top() {
        let bands = busy_sound().bands.len();
        let sound = steady(|band| if band < bands / 2 { 0.8 } else { 0.0 });
        let mut firewheel = Firewheel::default();
        let canvas = burn(&mut firewheel, &sound, 60, 1.0 / 60.0);
        // The light in a square of the picture, forty pixels each way, about a pixel.
        let light_about = |middle: (usize, usize)| -> f32 {
            (middle.1 - 20..middle.1 + 20)
                .flat_map(|y| (middle.0 - 20..middle.0 + 20).map(move |x| (x, y)))
                .map(|(x, y)| light_at(&canvas, x, y))
                .sum()
        };
        // The disc is 30 pixels from the middle to its edge. Under it, and over it.
        let (below, above) = (light_about((100, 155)), light_about((100, 45)));
        assert!(below > 5.0 * above, "{below} below the disc, {above} above");
        // To either side the two meet, and the sides are alike.
        let (left, right) = (light_about((45, 100)), light_about((155, 100)));
        assert!(left > above && right > above, "{left}, {right}, {above}");
        assert!(left < below && right < below, "{left}, {right}, {below}");
    }

    #[test]
    fn a_cell_of_the_grid_is_a_place_in_the_picture() {
        let sound = steady(|_| 0.0);
        let mut firewheel = Firewheel::default();
        // No time passes in any of this, so nothing burns and what is put in the grid by
        // hand stays as it is.
        burn(&mut firewheel, &sound, 1, 0.0);
        let around = firewheel.around;
        // Heat in a stretch of one row: twenty rows beyond those under the disc, and a
        // sixteenth of the way round, about the place a quarter turn from the bottom.
        let row = firewheel.sunk as usize + 20;
        for column in around / 4 - around / 32..around / 4 + around / 32 {
            firewheel.heat[row * around + column] = 1.0;
        }
        let canvas = burn(&mut firewheel, &sound, 1, 0.0);
        // That is to the right of the middle, fifty pixels out: thirty to the edge of the
        // disc, and twenty more.
        assert!(light_at(&canvas, 150, 100) > 1.0, "nothing to the right");
        for (x, y) in [(50, 100), (100, 50), (100, 150)] {
            assert!(light_at(&canvas, x, y) < 0.2, "light at {x}, {y}");
        }
        // And nowhere else along the way out.
        assert!(light_at(&canvas, 144, 100) < 0.2 && light_at(&canvas, 156, 100) < 0.2);
        // A sixteenth of a turn is twenty pixels long there: up and down from the middle of
        // the stretch it ends after ten.
        assert!(light_at(&canvas, 150, 93) > 1.0 && light_at(&canvas, 150, 107) > 1.0);
        assert!(light_at(&canvas, 148, 86) < 0.2 && light_at(&canvas, 148, 114) < 0.2);

        // The innermost rows are out of sight under the disc: heat in the third of them
        // shows nowhere.
        assert!((firewheel.sunk - SUNK * 100.5).abs() < 1e-3 && firewheel.sunk > 5.0);
        firewheel.heat.fill(0.0);
        firewheel.heat[2 * around..3 * around].fill(1.0);
        let canvas = burn(&mut firewheel, &sound, 1, 0.0);
        for y in 0..201 {
            for x in 0..201 {
                let out = (x as f32 - 100.0).hypot(y as f32 - 100.0);
                assert!(
                    out < 31.0 || light_at(&canvas, x, y) < 0.2,
                    "the bed shows at {x}, {y}"
                );
            }
        }
    }

    #[test]
    fn the_disc_is_round_on_screen_whatever_the_shape_of_a_pixel() {
        // Pixels half as wide as they are tall. It is 75.5 pixels from the middle of this
        // picture to its top, and further to its side as it looks on screen, so the disc is
        // 22.65 high from its middle.
        fn narrow(sound: &Analysis, dt: f32) -> Scene<'_> {
            Scene {
                dt,
                sound,
                pixel_aspect: 0.5,
            }
        }
        let mut sound = steady(|_| 0.0);
        let mut firewheel = Firewheel::default();
        let mut canvas = Canvas::new(401, 151);
        firewheel.draw(&mut canvas, &narrow(&sound, 0.0));
        // The edge of the disc, past the ring of the waveform: downward, and to the right.
        let lit = |canvas: &Canvas, x: usize, y: usize| light_at(canvas, x, y) > 0.3;
        let down = (17..75).find(|&step| lit(&canvas, 200, 75 + step));
        let across = (33..150).find(|&step| lit(&canvas, 200 + step, 75));
        assert_eq!((down, across), (Some(22), Some(44)));

        // A flame straight under the disc, one column of the grid wide, thirty rows out.
        // The column is where the two ends of the grid meet, and a pixel here is narrower
        // than it, so the pixel on either side of the middle has its share of the flame.
        let around = firewheel.around;
        firewheel.heat[(firewheel.sunk as usize + 30) * around] = 1.0;
        firewheel.draw(&mut canvas, &narrow(&sound, 0.0));
        let (left, middle, right) = (
            light_at(&canvas, 199, 128),
            light_at(&canvas, 200, 128),
            light_at(&canvas, 201, 128),
        );
        assert!(left > 0.2 && middle > left, "{left}, {middle}, {right}");
        assert!((left - right).abs() < 1e-3, "{left} and {right}");
        // That row of the grid lies between two rows of pixels, and both have their share
        // of it: the one above a little less than the one below.
        let above = light_at(&canvas, 200, 127);
        assert!(
            above > 0.3 && above < middle,
            "{above} above, {middle} below"
        );
        assert!(light_at(&canvas, 200, 126) < 0.2 && light_at(&canvas, 200, 129) < 0.2);

        // Sparks start outside the disc and fly outward, as it looks on screen.
        sound = steady(|_| 0.8);
        for _ in 0..30 {
            firewheel.draw(&mut canvas, &narrow(&sound, 1.0 / 60.0));
        }
        (sound.beat, sound.beats) = (1.0, sound.beats + 1);
        firewheel.draw(&mut canvas, &narrow(&sound, 1.0 / 60.0));
        assert!(firewheel.sparks.len() >= 10);
        for spark in &firewheel.sparks {
            let (off_x, off_y) = ((spark.x - 200.0) * 0.5, spark.y - 75.0);
            let (across, down) = (spark.across * 0.5, spark.down);
            // The beat has swollen the disc to 25.7 pixels high from its middle.
            assert!(off_x.hypot(off_y) > 26.5, "a spark at {off_x}, {off_y}");
            assert!(off_x * across + off_y * down > 0.0);
            // From half the speed of the fastest spark to all of it with all of the drift,
            // a picture after it was thrown.
            let speed = across.hypot(down) / 75.5;
            assert!(
                (0.48 * SPARK_FLY..SPARK_FLY.hypot(SPARK_DRIFT)).contains(&speed),
                "a spark at a speed of {speed}"
            );
        }
    }

    #[test]
    fn heat_is_read_between_cells_round_the_join_and_out_of_the_bed() {
        let mut firewheel = Firewheel::default();
        firewheel.lay_out(201, 201, 1.0);
        let (around, rows) = (firewheel.around, firewheel.rows);
        // Every cell holds a number of its own: its column, and a thousand for each row.
        // The bed holds others.
        for row in 0..rows {
            for column in 0..around {
                firewheel.before[row * around + column] = column as f32 + 1000.0 * row as f32;
            }
        }
        for (column, fuel) in firewheel.fuel.iter_mut().enumerate() {
            *fuel = -1000.0 - column as f32;
        }
        let last = (around - 1) as f32;
        assert_eq!(firewheel.heat_before(3.0, 2.0), 2003.0);
        assert_eq!(firewheel.heat_before(3.25, 2.5), 2503.25);
        // After the last column comes the first, and before the first the last.
        assert_eq!(firewheel.heat_before(last + 0.5, 0.0), last / 2.0);
        assert_eq!(firewheel.heat_before(-0.5, 0.0), last / 2.0);
        assert_eq!(firewheel.heat_before(around as f32 + 2.0, 1.0), 1002.0);
        assert_eq!(firewheel.heat_before(-2.0, 1.0), 1000.0 + last - 1.0);
        // Under the innermost row lies the bed.
        assert_eq!(firewheel.heat_before(5.0, -1.0), -1005.0);
        assert_eq!(firewheel.heat_before(5.0, -7.5), -1005.0);
        assert_eq!(firewheel.heat_before(5.0, -0.5), -500.0);
        // Beyond the outermost there is nothing.
        assert_eq!(firewheel.heat_before(5.0, rows as f32 + 3.0), 0.0);
        assert_eq!(
            firewheel.heat_before(5.0, rows as f32 - 0.5),
            (1000.0 * (rows - 1) as f32 + 5.0) / 2.0
        );
    }

    #[test]
    fn heat_spreads_as_far_sideways_in_any_row_and_none_is_made_or_lost() {
        let mut firewheel = Firewheel::default();
        firewheel.lay_out(201, 201, 1.0);
        let (around, rows) = (firewheel.around, firewheel.rows);
        // A spike of heat where the two ends of a row meet: in a row a third of the way
        // out, and in one near the far end, where a column is twice as wide.
        let spiked = [rows / 3, rows - 2];
        for row in spiked {
            firewheel.before[row * around] = 1.0;
        }
        // Half a second.
        for _ in 0..30 {
            firewheel.spread(1.0 / 60.0);
        }
        for row in spiked {
            let cells = &firewheel.before[row * around..(row + 1) * around];
            let total: f32 = cells.iter().sum();
            assert!((total - 1.0).abs() < 1e-4, "{total} of the heat is left");
            // It went both ways round alike.
            assert!(cells[1] > 0.0 && (cells[1] - cells[around - 1]).abs() < 1e-6);
            assert!(cells[2] > 0.0 && (cells[2] - cells[around - 2]).abs() < 1e-6);
            // How far it got, in pixels: the root of the mean square of the way from the
            // spike.
            let mean_square: f32 = cells
                .iter()
                .enumerate()
                .map(|(column, heat)| {
                    let away = column.min(around - column) as f32 * firewheel.wide[row];
                    heat * away * away
                })
                .sum();
            let (got, due) = (mean_square.sqrt(), SPREAD * firewheel.reach * 0.5f32.sqrt());
            assert!(
                (got / due - 1.0).abs() < 0.02,
                "{got} pixels in row {row}, and {due} were due"
            );
        }
        assert!(firewheel.wide[rows - 2] > 1.5 * firewheel.wide[rows / 3]);
    }

    #[test]
    fn the_fire_loses_more_heat_where_the_air_is_rough() {
        let sound = steady(|_| 0.0);
        let mut firewheel = Firewheel::default();
        burn(&mut firewheel, &sound, 1, 0.0);
        // As hot everywhere, so that it makes no difference where a cell takes its heat
        // from. Then one picture's worth of time.
        firewheel.heat.fill(1.0);
        burn(&mut firewheel, &sound, 1, 1.0 / 60.0);
        // A row that is clear of the bed and of the cold far out.
        let (around, row) = (firewheel.around, firewheel.rows / 3);
        let cells = &firewheel.heat[row * around..(row + 1) * around];
        let least = cells.iter().copied().fold(f32::MAX, f32::min);
        let most = cells.iter().copied().fold(f32::MIN, f32::max);
        // What a flame loses in that time where the cooling is neither more nor less than
        // `COOL` says. In the calmest air it loses `CALM` of that, and in the roughest
        // `ROUGH` more.
        let usual = COOL / 60.0;
        let (calmest, between) = (firewheel.thin[row] - most, most - least);
        assert!(
            (calmest / (usual * CALM) - 1.0).abs() < 0.2,
            "{calmest} lost in the calmest air, where {} was due",
            usual * CALM
        );
        assert!(
            (between / (usual * ROUGH) - 1.0).abs() < 0.2,
            "{between} more lost in the roughest air, where {} was due",
            usual * ROUGH
        );
        // The air is no rougher on one side of the place where the two ends of the grid
        // meet than on the other: in no row is the step in heat there the steepest.
        for row in firewheel.rows / 4..firewheel.rows / 2 {
            let step = |column: usize| {
                let next = (column + 1) % around;
                (firewheel.heat[row * around + column] - firewheel.heat[row * around + next]).abs()
            };
            let within = (0..around - 1).map(step).fold(0.0f32, f32::max);
            assert!(
                step(around - 1) <= within,
                "in row {row} a step of {} where the ends meet, and none above {within} elsewhere",
                step(around - 1)
            );
        }
    }

    #[test]
    fn the_air_pushes_the_flames_sideways_one_way_here_and_the_other_there() {
        let sound = steady(|_| 0.0);
        let mut firewheel = Firewheel::default();
        burn(&mut firewheel, &sound, 1, 0.0);
        let (around, rows) = (firewheel.around, firewheel.rows);
        // Sixteen straight flames: columns of the grid that are hot from end to end.
        let flames: Vec<usize> = (0..16).map(|flame| flame * around / 16 + 7).collect();
        for &column in &flames {
            for row in 0..rows {
                firewheel.heat[row * around + column] = 10.0;
            }
        }
        burn(&mut firewheel, &sound, 1, 1.0 / 60.0);
        // How far the middle of each flame's heat is from where it was, in columns, in a
        // row of the grid.
        let moved_in = |row: usize| -> Vec<f32> {
            (flames.iter())
                .map(|&column| {
                    let about = column - 6..column + 7;
                    let heat = |at: usize| firewheel.heat[row * around + at];
                    let total: f32 = about.clone().map(heat).sum();
                    let turned: f32 = (about.clone())
                        .map(|at| heat(at) * (at as f32 - column as f32))
                        .sum();
                    turned / total
                })
                .collect()
        };
        // Just outside the rim the air pushes with little more than a quarter of its
        // strength.
        let row = firewheel.sunk as usize + 3;
        let furthest = SWAY * (SWAY_LOW + 0.05) * firewheel.reach / 60.0 / firewheel.wide[row];
        let moved = moved_in(row);
        assert!(
            moved.iter().all(|columns| columns.abs() < furthest),
            "{moved:?} at the rim, and no further than {furthest} was due"
        );
        assert!(moved.iter().any(|columns| columns.abs() > 0.2 * furthest));
        // Half way out it pushes with nearly all of it.
        let row = rows / 2;
        let moved = moved_in(row);
        let furthest = SWAY * firewheel.reach / 60.0 / firewheel.wide[row];
        assert!((0.8..2.0).contains(&furthest), "{furthest} columns at most");
        assert!(
            moved.iter().all(|columns| columns.abs() < furthest + 0.01),
            "{moved:?}, and no further than {furthest} was due"
        );
        let (left, right) = moved
            .iter()
            .fold((0.0f32, 0.0f32), |(left, right), &columns| {
                (left.min(columns), right.max(columns))
            });
        assert!(
            left < -0.2 && right > 0.2,
            "pushed {left} one way at most and {right} the other"
        );

        // A flame in the last column of the grid is pushed as one in the first is, all
        // but: they stand side by side.
        let pushed = |column: usize| -> Vec<f32> {
            let mut firewheel = Firewheel::default();
            burn(&mut firewheel, &sound, 1, 0.0);
            for row in 0..rows {
                firewheel.heat[row * around + column] = 10.0;
            }
            burn(&mut firewheel, &sound, 1, 1.0 / 60.0);
            (rows / 4..rows * 2 / 3)
                .map(|row| {
                    // Seven columns either side of the flame, round the join.
                    let about = (0..15).map(|step| (column + around + step - 7) % around);
                    let heat = |at: usize| firewheel.heat[row * around + at];
                    let total: f32 = about.clone().map(heat).sum();
                    let turned: f32 = (about.enumerate())
                        .map(|(step, at)| heat(at) * (step as f32 - 7.0))
                        .sum();
                    turned / total
                })
                .collect()
        };
        let (last, first) = (pushed(around - 1), pushed(0));
        let apart = (last.iter().zip(&first))
            .map(|(last, first)| (last - first).abs())
            .fold(0.0f32, f32::max);
        let hardest = first
            .iter()
            .fold(0.0f32, |most, moved| most.max(moved.abs()));
        assert!(
            hardest > 0.2,
            "the air pushes {hardest} columns at the join"
        );
        assert!(
            apart < 0.05,
            "{apart} columns between the push either side of the join"
        );
    }

    #[test]
    fn the_air_is_as_it_was_once_all_its_patches_have_gone_by() {
        for step in 0..300 {
            let (round, along) = (step as f32 * 0.0137 % 1.0, step as f32 * 0.31);
            let (rough, push) = air(round, along);
            assert!((0.0..=1.0).contains(&rough) && (-1.0..=1.0).contains(&push));
            let again = air(round, along - AIR_REPEATS);
            assert!(
                (rough - again.0).abs() < 0.01 && (push - again.1).abs() < 0.01,
                "{rough} and {push}, then {again:?}"
            );
            // And it is the same after a whole turn round the disc.
            let round_again = air(round + 1.0, along);
            assert!((rough - round_again.0).abs() < 0.01 && (push - round_again.1).abs() < 0.01);
        }
    }

    #[test]
    fn no_flame_gets_to_the_far_end_of_the_grid() {
        // As loud as a sound can be, with a beat that never ends.
        let mut sound = steady(|_| 1.0);
        (sound.bass, sound.beat) = (1.0, 1.0);
        let mut firewheel = Firewheel::default();
        // A picture so wide that the whole of the grid is in it. In a narrower one the
        // grid ends at the corners, out of sight, and a flame may well get there.
        let mut canvas = Canvas::new(221, 101);
        for _ in 0..120 {
            firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        let (around, rows) = (firewheel.around, firewheel.rows);
        assert_eq!(
            rows,
            (firewheel.sunk + FAR * firewheel.reach).ceil() as usize + 2
        );
        let outermost = (0..rows)
            .rev()
            .find(|row| {
                firewheel.heat[row * around..(row + 1) * around]
                    .iter()
                    .any(|&heat| heat > 0.0)
            })
            .expect("a fire");
        assert!(outermost > rows / 2, "the fire ends at row {outermost}");
        assert!(
            outermost < rows - 5,
            "a flame is at row {outermost} of {rows}"
        );
    }

    #[test]
    fn bass_and_a_beat_drive_the_flames_further_out() {
        // How far the flames reach all round the disc, on average over two thirds of a
        // second.
        let reach_with = |bass: f32, beat: f32| {
            let mut sound = steady(|_| 0.6);
            (sound.bass, sound.beat) = (bass, beat);
            let mut firewheel = Firewheel::default();
            burn_small(&mut firewheel, &sound, 30, 1.0 / 60.0);
            mean(&flames_over(&mut firewheel, &sound, 40, 1.0 / 60.0))
        };
        let (plain, with_bass, with_beat) = (
            reach_with(0.0, 0.0),
            reach_with(1.0, 0.0),
            reach_with(0.0, 1.0),
        );
        assert!(
            with_bass > 1.08 * plain,
            "{with_bass} rows with bass, {plain} without"
        );
        // A beat makes the flames faster, and gives them more to burn as well.
        assert!(
            with_beat > 1.5 * plain,
            "{with_beat} rows with a beat, {plain} without"
        );
    }

    #[test]
    fn the_fire_throws_a_glow_on_the_dark_about_it_and_the_bass_lights_the_disc() {
        // A fire that has not begun to burn, since no time passes.
        let picture = |bass: f32| {
            let mut sound = steady(|_| 0.0);
            sound.bass = bass;
            burn(&mut Firewheel::default(), &sound, 1, 0.0)
        };
        let (quiet, loud) = (picture(0.0), picture(1.0));
        // Just outside the disc, which the bass makes 35 pixels from the middle to its
        // edge, and further out.
        let (near, further) = (light_at(&quiet, 138, 100), light_at(&quiet, 175, 100));
        assert!(near > 0.02, "a glow of {near} at the rim");
        assert!(further < near, "{further} further out, {near} at the rim");
        assert!(light_at(&loud, 138, 100) > 2.0 * near);
        // It does not reach the corners.
        assert_eq!(light_at(&loud, 0, 0), 0.0);
        // The middle of the disc is dark without bass.
        assert_eq!(light_at(&quiet, 100, 100), 0.0);
        assert!(light_at(&loud, 100, 100) > 0.3);
        // The disc has a bright edge, thirty pixels from the middle, and is dark inside
        // it as far as the ring of the waveform.
        assert!(light_at(&quiet, 130, 100) > 0.5);
        assert_eq!(light_at(&quiet, 127, 100), 0.0);
        assert!(light_at(&quiet, 132, 100) < 0.2);
        // A beat makes that edge brighter, wherever the beat has put it.
        let mut sound = steady(|_| 0.0);
        sound.beat = 1.0;
        let kicked = burn(&mut Firewheel::default(), &sound, 1, 0.0);
        let brightest = |canvas: &Canvas| {
            (126..140)
                .map(|x| light_at(canvas, x, 100))
                .fold(0.0f32, f32::max)
        };
        assert!(
            brightest(&kicked) > 1.2 * brightest(&quiet),
            "{} with a beat, {} without",
            brightest(&kicked),
            brightest(&quiet)
        );
    }

    #[test]
    fn the_fire_takes_a_moment_to_catch_up_with_a_sudden_sound() {
        let mut firewheel = Firewheel::default();
        let fuel = |firewheel: &Firewheel| {
            firewheel.fuel.iter().sum::<f32>() / firewheel.fuel.len() as f32
        };
        burn_small(&mut firewheel, &steady(|_| 0.0), 30, 1.0 / 60.0);
        let embers = fuel(&firewheel);
        let loud = steady(|_| 1.0);
        burn_small(&mut firewheel, &loud, 1, 1.0 / 60.0);
        let at_once = fuel(&firewheel);
        burn_small(&mut firewheel, &loud, 59, 1.0 / 60.0);
        let in_the_end = fuel(&firewheel);
        assert!((0.15..0.35).contains(&embers), "{embers} with no sound");
        assert!(
            (0.8..1.2).contains(&in_the_end),
            "{in_the_end} at full level"
        );
        // After one picture the quickest places are a third of the way there and the
        // slowest have hardly begun.
        let share = (at_once - embers) / (in_the_end - embers);
        assert!(
            (0.08..0.4).contains(&share),
            "{share} of the way after one picture"
        );
    }

    #[test]
    fn fuel_and_speed_are_uneven_round_the_disc_and_the_fuel_flickers() {
        let sound = steady(|_| 0.7);
        let mut firewheel = Firewheel::default();
        burn(&mut firewheel, &sound, 60, 1.0 / 60.0);
        let around = firewheel.around;
        let ends = |values: &[f32]| {
            values
                .iter()
                .fold((f32::MAX, f32::MIN), |(least, most), &value| {
                    (least.min(value), most.max(value))
                })
        };
        let (slowest, fastest) = ends(&firewheel.lift);
        assert!(slowest < 0.85 && fastest > 1.15, "{slowest} to {fastest}");
        assert!(slowest >= 0.999 - LIFT_UNEVEN && fastest <= 1.001 + LIFT_UNEVEN);
        let (least, most) = ends(&firewheel.fuel);
        assert!(
            least > 0.0 && most > 2.0 * least,
            "fuel from {least} to {most}"
        );
        // Neither has a step where the two ends of the grid meet.
        for values in [&firewheel.lift, &firewheel.fuel] {
            let step = |column: usize| (values[column] - values[(column + 1) % around]).abs();
            let within = (0..around - 1).map(step).fold(0.0f32, f32::max);
            assert!(
                step(around - 1) <= within,
                "a step of {} where the ends meet, and none above {within} elsewhere",
                step(around - 1)
            );
        }
        // A tenth of a second on, the fuel under many a place is another.
        let before = firewheel.fuel.clone();
        burn(&mut firewheel, &sound, 6, 1.0 / 60.0);
        let changed = (firewheel.fuel.iter().zip(&before))
            .filter(|(now, then)| (*now - *then).abs() > 0.05)
            .count();
        assert!(
            changed > around / 4,
            "the fuel changed in {changed} of {around}"
        );
    }

    #[test]
    fn the_notes_and_the_rough_air_move_on_with_time() {
        // A second of a sound with this much middle and this much bass in it.
        let after = |mid: f32, bass: f32| {
            let mut sound = steady(|_| 0.5);
            (sound.mid, sound.bass) = (mid, bass);
            let mut firewheel = Firewheel::default();
            burn_in(&mut firewheel, &sound, 60, 1.0 / 60.0, 41);
            (firewheel.spun, firewheel.risen)
        };
        let (spun, risen) = after(0.0, 0.0);
        assert!((spun - SPIN).abs() < 1e-4, "the notes went {spun} turns");
        // The rough air flies out with the flames: as far as they do, counted in patches.
        assert!(
            (risen - RISE / GRAIN_LONG).abs() < 0.01,
            "the air flew {risen} patches"
        );
        let (spun, risen) = after(1.0, 1.0);
        assert!(
            (spun - (SPIN + SPIN_MID)).abs() < 1e-4,
            "the notes went {spun} turns"
        );
        assert!(
            (risen - (RISE + RISE_BASS) / GRAIN_LONG).abs() < 0.01,
            "the air flew {risen} patches"
        );
    }

    #[test]
    fn a_fire_whose_wheel_is_a_third_of_the_way_round_burns_green() {
        let sound = steady(|_| 0.9);
        let mut firewheel = Firewheel::default();
        let red = burn(&mut firewheel, &sound, 60, 1.0 / 60.0);
        // The wheel put where it would be some time on, in every row at once.
        (firewheel.turned, firewheel.shown) = (1.0 / 3.0, 1.0 / 3.0);
        firewheel.turns.fill(1.0 / 3.0);
        let green = burn(&mut firewheel, &sound, 1, 0.0);
        // A ring of the picture just outside the disc, where the fire is hot: orange
        // before, and after it what orange is a third of a turn on.
        let (was, is) = (
            ring_colour(&red, 32.0, 36.0),
            ring_colour(&green, 32.0, 36.0),
        );
        assert!(was[0] > was[1] && was[1] > was[2], "{was:?}");
        assert!(is[1] > 0.85 && is[1] > is[2] && is[2] > is[0], "{is:?}");
        // The edge of the disc has the colours of the fire at its rim: white hot, with a
        // little of the colour left in it.
        let (was, is) = (
            red.pixels()[100 * 201 + 130],
            green.pixels()[100 * 201 + 130],
        );
        assert!(was[0] > was[2] && is[2] > is[0], "{was:?}, then {is:?}");

        // A spark has the colours the fire has at the disc when it is thrown: a third of
        // the way round the wheel, and what the beat that throws it has kicked them on.
        let mut beat = steady(|_| 0.9);
        (beat.beat, beat.beats) = (1.0, sound.beats + 1);
        burn(&mut firewheel, &beat, 1, 1.0 / 60.0);
        assert!(firewheel.sparks.len() >= 10);
        for spark in &firewheel.sparks {
            let step = spark.tone / SHADES;
            assert!(
                (HUES / 3..HUES / 3 + HUES / 16).contains(&step),
                "a spark at step {step} of the wheel"
            );
        }
    }

    #[test]
    fn the_fire_burns_all_round_the_disc_and_dies_down_to_low_flames_in_silence() {
        let mut firewheel = Firewheel::default();
        let sound = steady(|_| 0.9);
        burn_small(&mut firewheel, &sound, 30, 1.0 / 60.0);
        let loud = flames_over(&mut firewheel, &sound, 30, 1.0 / 60.0);
        // No two places burn alike, but all of them burn.
        assert!(
            mean(&loud) > 15.0 && loud.iter().all(|&rows| rows > 6.0),
            "{loud:?}"
        );
        let sound = steady(|_| 0.0);
        burn_small(&mut firewheel, &sound, 60, 1.0 / 60.0);
        // What is left is low and uneven: here a flame, there next to none.
        let quiet = flames_over(&mut firewheel, &sound, 30, 1.0 / 60.0);
        assert!(
            (0.7..5.0).contains(&mean(&quiet)) && quiet.iter().all(|&rows| rows < 8.0),
            "{quiet:?} rows burn in silence"
        );
    }

    #[test]
    fn the_fire_is_hottest_at_the_rim_and_bright_there() {
        let sound = steady(|_| 0.9);
        let mut firewheel = Firewheel::default();
        let canvas = burn(&mut firewheel, &sound, 60, 1.0 / 60.0);
        // The disc reaches 30 pixels from the middle. A ring of pixels just outside it, and
        // two further out.
        let (rim, further, far) = (
            ring_colour(&canvas, 32.0, 36.0),
            ring_colour(&canvas, 50.0, 54.0),
            ring_colour(&canvas, 75.0, 79.0),
        );
        let light = |colour: Rgb| colour.iter().sum::<f32>();
        assert!(
            light(rim) > light(further) && light(further) > light(far),
            "{rim:?}, {further:?}, {far:?}"
        );
        // The wheel has not turned, so these are the colours of the fire. At the rim a
        // loud band is orange to yellow: full red, and green well up.
        assert!(rim[0] > 0.85 && rim[1] > 0.35 && rim[2] < 0.3, "{rim:?}");
    }

    #[test]
    fn the_fire_reaches_as_far_at_any_frame_rate() {
        let sound = steady(|_| 0.7);
        // On average over a second, once it has burnt for half of one.
        let reach_at = |rate: usize| {
            let mut firewheel = Firewheel::default();
            burn_small(&mut firewheel, &sound, rate / 2, 1.0 / rate as f32);
            mean(&flames_over(
                &mut firewheel,
                &sound,
                rate,
                1.0 / rate as f32,
            ))
        };
        let (slow, usual, fast) = (reach_at(24), reach_at(60), reach_at(144));
        assert!(
            (slow / usual - 1.0).abs() < 0.12 && (fast / usual - 1.0).abs() < 0.12,
            "{slow} rows at 24 a second, {usual} at 60, {fast} at 144"
        );
    }

    #[test]
    fn the_fire_stands_still_while_no_time_passes() {
        let sound = steady(|band| 0.3 + 0.006 * band as f32);
        let mut firewheel = Firewheel::default();
        let before = burn(&mut firewheel, &sound, 60, 1.0 / 60.0);
        // A player that is paused draws the picture again as it stands.
        let after = burn(&mut firewheel, &sound, 5, 0.0);
        assert_eq!(before.pixels(), after.pixels());
    }

    #[test]
    fn the_disc_swells_with_the_bass_and_the_fire_goes_out_with_it() {
        let mut sound = steady(|_| 0.8);
        let mut firewheel = Firewheel::default();
        burn(&mut firewheel, &sound, 60, 1.0 / 60.0);
        // No more time passes, so the fire is the same in both pictures. Along the row
        // through the middle, to the right: where the edge of the disc is, past the ring
        // of the waveform, and the last pixel that a flame lights brightly.
        let measure = |canvas: &Canvas| {
            let edge = (126..201).find(|&x| light_at(canvas, x, 100) > 0.5);
            let tip = (126..201).rev().find(|&x| light_at(canvas, x, 100) > 0.3);
            (
                edge.expect("the disc has no edge") - 100,
                tip.expect("no flame") - 100,
            )
        };
        let (edge, tip) = measure(&burn(&mut firewheel, &sound, 1, 0.0));
        sound.bass = 1.0;
        let (swollen_edge, swollen_tip) = measure(&burn(&mut firewheel, &sound, 1, 0.0));
        // The disc is 30 pixels from the middle to its edge, and full bass adds five.
        assert!((29..=31).contains(&edge), "the edge is {edge} pixels out");
        assert!(
            (34..=36).contains(&swollen_edge),
            "with bass the edge is {swollen_edge} pixels out"
        );
        assert!(tip > edge + 10, "the flame ends {tip} pixels out");
        // A full beat adds four pixels.
        (sound.bass, sound.beat) = (0.0, 1.0);
        let (kicked_edge, _) = measure(&burn(&mut firewheel, &sound, 1, 0.0));
        assert!(
            (33..=35).contains(&kicked_edge),
            "with a beat the edge is {kicked_edge} pixels out"
        );
        // The glow about the fire is brighter with the bass too, which lights a pixel or
        // two more.
        assert!(
            (3..=9).contains(&(swollen_tip - tip)),
            "the flame ends at {tip}, and with bass at {swollen_tip}"
        );
    }

    #[test]
    fn the_waveform_is_a_ring_inside_the_disc() {
        let mut sound = steady(|_| 0.0);
        let mut firewheel = Firewheel::default();
        let canvas = burn(&mut firewheel, &sound, 1, 0.0);
        // A flat wave is a circle at 0.6 of the disc: 18 pixels out.
        let ring_at =
            |canvas: &Canvas| (5..26).find(|&step| light_at(canvas, 100 + step, 100) > 0.5);
        assert!(
            ring_at(&canvas).is_some_and(|out| (17..=19).contains(&out)),
            "{:?}",
            ring_at(&canvas)
        );
        // A wave pushes it out.
        sound.left.fill(0.8);
        sound.right.fill(0.8);
        let canvas = burn(&mut firewheel, &sound, 1, 0.0);
        assert!(
            ring_at(&canvas).is_some_and(|out| out >= 23),
            "{:?}",
            ring_at(&canvas)
        );
    }

    #[test]
    fn a_picture_of_another_size_is_laid_out_afresh_and_the_wheel_stays_where_it_is() {
        let sound = steady(|_| 0.9);
        let mut firewheel = Firewheel::default();
        burn(&mut firewheel, &sound, 30, 1.0 / 60.0);
        assert_eq!(
            (firewheel.places.len(), firewheel.reach),
            (201 * 201, 100.5)
        );
        // No more of the grid is kept than can be seen. The corners of a square picture
        // are 141 pixels from its middle, which is 111 from the rim of the disc, and
        // there are eight rows under the disc and two to spare.
        assert_eq!(firewheel.rows, 122);
        (firewheel.turned, firewheel.shown) = (0.4, 0.4);
        let mut sound = sound;
        (sound.beat, sound.beats) = (1.0, sound.beats + 1);
        burn(&mut firewheel, &sound, 1, 1.0 / 60.0);
        assert!(!firewheel.sparks.is_empty());

        // The terminal is resized. The sparks were where they were in the old picture,
        // and are not kept.
        sound.beat = 0.0;
        let mut canvas = Canvas::new(120, 51);
        firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        assert!(
            firewheel.sparks.is_empty(),
            "{} sparks",
            firewheel.sparks.len()
        );
        assert_eq!((firewheel.places.len(), firewheel.reach), (120 * 51, 25.5));
        assert_eq!(firewheel.heat.len(), firewheel.around * firewheel.rows);
        assert_eq!(firewheel.turns.len(), firewheel.rows);
        // The fire starts again from nothing, in the colours it had.
        assert!(
            firewheel
                .turns
                .iter()
                .all(|turned| (turned - 0.4).abs() < 0.05),
            "{:?}",
            firewheel.turns
        );
        // The same size in pixels of another shape is another picture as well: with
        // narrower pixels the corner is not as far from the middle.
        let corner = firewheel.places[0].out;
        let narrow = Scene {
            dt: 1.0 / 60.0,
            sound: &sound,
            pixel_aspect: 0.5,
        };
        firewheel.draw(&mut canvas, &narrow);
        assert!(
            firewheel.places[0].out < 0.7 * corner,
            "{} and {corner}",
            firewheel.places[0].out
        );

        // A picture that is higher than wide is measured by its width, so that as much of
        // the fire fits into it as into one that is wider than high.
        for (width, height) in [(101, 301), (301, 101)] {
            firewheel.draw(&mut Canvas::new(width, height), &scene(&sound, 0.0));
            assert_eq!(firewheel.reach, 50.5, "{width} by {height}");
        }
        // It is the width as it looks on screen that counts: 301 pixels half as wide as
        // they are high come to 150.5.
        firewheel.draw(&mut Canvas::new(301, 201), &narrow);
        assert_eq!(firewheel.reach, 75.25);
    }

    #[test]
    fn a_spark_burns_out_though_it_is_still_in_the_picture() {
        let mut sound = steady(|_| 0.8);
        let mut firewheel = Firewheel::default();
        // A picture so wide that a spark thrown to the side does not get out of it.
        let mut canvas = Canvas::new(401, 101);
        for _ in 0..30 {
            firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        (sound.beat, sound.beats) = (1.0, sound.beats + 1);
        firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        sound.beat = 0.0;
        // The shortest-lived are gone in under half a second, and the rest are where
        // they got to: none of them near an edge to either side.
        for _ in 0..40 {
            firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        let thrown_sideways = |firewheel: &Firewheel| {
            let all = firewheel.sparks.iter();
            all.filter(|spark| (20.0..80.0).contains(&spark.y)).count()
        };
        assert!(
            thrown_sideways(&firewheel) >= 3,
            "{} left",
            firewheel.sparks.len()
        );
        assert!(
            (firewheel.sparks.iter()).all(|spark| (50.0..350.0).contains(&spark.x)),
            "a spark got to the side of the picture"
        );
        // The longest-lived glows for `SPARK_LIFE` seconds.
        for _ in 0..30 {
            firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        assert!(
            firewheel.sparks.is_empty(),
            "{} left",
            firewheel.sparks.len()
        );
    }

    #[test]
    fn the_notes_run_up_both_sides_of_the_disc_alike() {
        assert_eq!(note_at(0.0, 0.0), 0.0);
        assert_eq!(note_at(0.5, 0.0), 1.0);
        assert_eq!(note_at(0.25, 0.0), 0.5);
        assert_eq!(note_at(0.75, 0.0), 0.5);
        for step in 0..=100 {
            let round = step as f32 / 100.0;
            let (right, left) = (note_at(round, 0.0), note_at(1.0 - round, 0.0));
            assert!((right - left).abs() < 1e-5, "{right} and {left} at {round}");
            // There is no jump where a turn is complete, whichever way the notes have
            // gone round.
            for spun in [0.0, 0.3, 0.999] {
                let (here, next) = (note_at(round, spun), note_at(round + 0.001, spun));
                assert!((here - next).abs() < 0.003, "{here}, then {next}");
            }
        }
        // The notes go round with time: what was at the bottom is a quarter turn on.
        assert!((note_at(0.75, 0.25) - 0.0).abs() < 1e-5);
    }

    #[test]
    fn the_fire_has_no_seam_where_the_two_ends_of_the_grid_meet() {
        let mut firewheel = Firewheel::default();
        let sound = steady(|band| 0.3 + 0.6 * (band as f32 * 0.4).sin().abs());
        burn_small(&mut firewheel, &sound, 60, 1.0 / 60.0);
        let around = firewheel.around;
        // The step in heat from a column to the next one round, wherever it is steepest:
        // anywhere in the grid, and from the last column on to the first.
        let step = |row: usize, column: usize| {
            let next = (column + 1) % around;
            (firewheel.heat[row * around + column] - firewheel.heat[row * around + next]).abs()
        };
        let steepest = |columns: std::ops::Range<usize>| {
            (0..firewheel.rows)
                .flat_map(|row| columns.clone().map(move |column| (row, column)))
                .map(|(row, column)| step(row, column))
                .fold(0.0f32, f32::max)
        };
        let (within, across) = (steepest(0..around - 1), steepest(around - 1..around));
        assert!(within > 0.01, "the fire is the same all round: {within}");
        assert!(across > 0.0, "nothing burns where the ends meet");
        assert!(
            across <= within,
            "a step of {across} where the ends meet, and none above {within} elsewhere"
        );
    }

    #[test]
    fn a_colour_comes_apart_and_goes_together_again() {
        for colour in [
            [1.0, 0.0, 0.0],
            [0.6, 0.05, 0.0],
            [1.0, 0.86, 0.28],
            [0.2, 0.9, 0.4],
            [0.1, 0.2, 0.7],
            [0.9, 0.1, 0.8],
            [0.5, 0.5, 0.5],
            [0.0, 0.0, 0.0],
        ] {
            let (hue, saturation, value) = apart(colour);
            let together = hsv(hue, saturation, value);
            assert!(
                (0..3).all(|part| (together[part] - colour[part]).abs() < 1e-5),
                "{colour:?} came back as {together:?}"
            );
        }
        assert_eq!(apart([1.0, 0.0, 0.0]), (0.0, 1.0, 1.0));
        let (hue, _, _) = apart([0.0, 0.0, 1.0]);
        assert!((hue - 2.0 / 3.0).abs() < 1e-6, "blue is at {hue}");
    }

    #[test]
    fn a_wheel_that_is_not_turned_shows_the_colours_of_the_fire() {
        for shade in 0..SHADES {
            let heat = shade as f32 / (SHADES - 1) as f32 * HOTTEST;
            let (own, shown) = (GLOW.at(heat), FLAME[shade]);
            assert!(
                (0..3).all(|part| (own[part] - shown[part]).abs() < 1e-4),
                "{shown:?} for {own:?} at a heat of {heat}"
            );
        }
        assert_eq!(FLAME.len(), HUES * SHADES);
        assert_eq!(shade_of(0.0), 0);
        assert_eq!(shade_of(HOTTEST), SHADES - 1);
        assert_eq!(shade_of(99.0), SHADES - 1);
        assert_eq!(shade_of(-1.0), 0);
    }

    #[test]
    fn the_wheel_takes_the_fire_through_green_and_blue_and_back() {
        // A heat at which the fire is red.
        let shade = shade_of(0.35);
        let strongest = |turned: f32| {
            let colour = FLAME[tone_of(turned) + shade];
            (0..3)
                .max_by(|&a, &b| colour[a].total_cmp(&colour[b]))
                .expect("three parts")
        };
        assert_eq!(strongest(0.0), 0);
        assert_eq!(strongest(1.0 / 3.0), 1);
        assert_eq!(strongest(2.0 / 3.0), 2);
        // A whole turn is no turn, and turns below nothing count from the other end.
        assert_eq!(tone_of(1.0), tone_of(0.0));
        assert_eq!(tone_of(7.25), tone_of(0.25));
        assert_eq!(tone_of(-0.25), tone_of(0.75));
        assert_eq!(tone_of(0.5), HUES / 2 * SHADES);
        // No step of the wheel is a jump, at any heat.
        for turn in 0..HUES {
            for shade in (0..SHADES).step_by(15) {
                let (here, next) = (
                    FLAME[turn * SHADES + shade],
                    FLAME[(turn + 1) % HUES * SHADES + shade],
                );
                assert!(
                    (0..3).all(|part| (here[part] - next[part]).abs() < 0.04),
                    "{here:?}, then {next:?}"
                );
            }
        }
    }

    #[test]
    fn no_colour_of_the_wheel_is_darker_to_the_eye_than_the_fires_own() {
        for turn in 0..HUES {
            for shade in 0..SHADES {
                let (own, turned) = (FLAME[shade], FLAME[turn * SHADES + shade]);
                assert!(
                    light_of(turned) >= light_of(own) - 1e-4,
                    "{turned:?} for {own:?}"
                );
            }
        }
        // Blue is the colour that needed help: without it, it would be a third as light.
        let blue = FLAME[tone_of(2.0 / 3.0) + shade_of(0.35)];
        assert!(blue[2] > 0.9 && blue[0] > 0.1 && blue[1] > 0.1, "{blue:?}");
    }

    /// Draw two seconds of a sound that is this intense and this hard and has this many
    /// beats, and say how far the wheel has turned.
    fn turned_by(intensity: f32, hardness: f32, beats: usize) -> f32 {
        let mut sound = steady(|_| 0.5);
        (sound.intensity, sound.hardness) = (intensity, hardness);
        let mut firewheel = Firewheel::default();
        let mut canvas = Canvas::new(60, 60);
        for frame in 0..120 {
            if beats > 0 && frame % (120 / beats) == 5 {
                (sound.beat, sound.beats) = (1.0, sound.beats + 1);
            } else {
                sound.beat *= 0.9;
            }
            firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        firewheel.turned
    }

    #[test]
    fn the_wheel_turns_as_fast_as_the_music_is_intense_and_hard() {
        let full = turned_by(1.0, 1.0, 0);
        assert!(
            (full - 2.0 * TURN).abs() < 1e-4,
            "{full} turns in two seconds of music as intense and as hard as it gets"
        );
        // Half as fast for a passage half as intense, and for a piece half as hard, and a
        // quarter as fast for both.
        for (intensity, hardness, share) in [(0.5, 1.0, 0.5), (1.0, 0.5, 0.5), (0.5, 0.5, 0.25)] {
            let turned = turned_by(intensity, hardness, 0);
            assert!(
                (turned - share * full).abs() < 1e-4,
                "{turned} turns at an intensity of {intensity} and a hardness of {hardness}"
            );
        }
        // In silence it stands still, and so it does for a sound that is calm all through,
        // however strong: a steady noise.
        assert_eq!(turned_by(0.0, 1.0, 0), 0.0);
        assert_eq!(turned_by(1.0, 0.0, 0), 0.0);
        // Beats do not turn it, however many and however hard: they kick the colours, and
        // the colours fall back.
        assert_eq!(turned_by(0.0, 1.0, 4), 0.0);
        assert!((turned_by(0.5, 1.0, 4) - 0.5 * full).abs() < 1e-6);
        // More than all the way there is not, of either, and less than nothing neither.
        assert!((turned_by(7.0, 1.0, 0) - full).abs() < 1e-6);
        assert!((turned_by(1.0, 7.0, 0) - full).abs() < 1e-6);
        assert_eq!(turned_by(-3.0, 1.0, 0), 0.0);
        assert_eq!(turned_by(1.0, -3.0, 0), 0.0);
        assert_eq!(turned_by(-3.0, -3.0, 0), 0.0);
    }

    #[test]
    fn a_beat_kicks_the_colours_at_the_disc_and_the_kick_runs_outward() {
        let mut sound = steady(|_| 0.5);
        let mut firewheel = Firewheel::default();
        burn(&mut firewheel, &sound, 60, 1.0 / 60.0);
        let rows = firewheel.rows;
        // How far ahead of the wheel the colours of a row are, in turns.
        let ahead = |firewheel: &Firewheel, row: usize| firewheel.turns[row] - firewheel.turned;
        // Before the beat every row has the same colours: the wheel stands still.
        assert!((0..rows).all(|row| ahead(&firewheel, row) == 0.0));

        (sound.beat, sound.beats) = (1.0, sound.beats + 1);
        burn(&mut firewheel, &sound, 4, 1.0 / 60.0);
        let (inner, outer) = (ahead(&firewheel, 0), ahead(&firewheel, rows - 1));
        assert!(inner > 0.6 * KICK, "the disc is {inner} turns ahead");
        assert!(inner < KICK, "the kick came all at once: {inner}");
        // The flames at the far end set out before the beat.
        assert_eq!(outer, 0.0, "the far end is ahead already");

        // The pulse of the beat is over, and what it kicked flies on.
        sound.beat = 0.0;
        burn(&mut firewheel, &sound, 10, 1.0 / 60.0);
        let furthest_ahead = (0..rows)
            .max_by(|&a, &b| firewheel.turns[a].total_cmp(&firewheel.turns[b]))
            .expect("rows");
        assert!(
            (20..rows - 1).contains(&furthest_ahead),
            "the kick is at row {furthest_ahead} of {rows}"
        );
        let inner = ahead(&firewheel, 0);
        assert!(inner < 0.1 * KICK, "the disc is still {inner} turns ahead");
    }

    #[test]
    fn the_wheel_goes_all_the_way_round_and_its_numbers_stay_small() {
        let mut sound = steady(|_| 0.5);
        (sound.intensity, sound.hardness) = (1.0, 1.0);
        let mut firewheel = Firewheel::default();
        let mut canvas = Canvas::new(60, 60);
        // The wheel is all but round once, and has been for a while.
        firewheel.draw(&mut canvas, &scene(&sound, 0.0));
        (firewheel.turned, firewheel.shown) = (0.99, 0.99);
        firewheel.turns.fill(0.99);
        // It goes on round, a sixtieth of a second at a time, with a beat that never ends.
        sound.beat = 1.0;
        let mut round = false;
        for _ in 0..60 {
            let before = firewheel.turned;
            firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
            round |= firewheel.turned < before;
            assert!((0.0..1.0).contains(&firewheel.turned));
            // The turn that is taken off the wheel is taken off what it shows at the disc
            // and off every row with it. What it shows is never more than the kick ahead,
            // and from one row to the next the colours do not jump.
            let ahead = firewheel.shown - firewheel.turned;
            assert!((0.0..KICK + 1e-4).contains(&ahead), "{ahead} turns ahead");
            assert!(
                (firewheel.turns.windows(2)).all(|pair| (pair[0] - pair[1]).abs() < 0.05),
                "{:?}",
                firewheel.turns
            );
            assert!((firewheel.turns[0] - firewheel.shown).abs() < 0.05);
        }
        assert!(round, "the wheel did not get round");

        // And on, a fifth of a second at a time to get round quickly: nine times more.
        let (mut rounds, mut before) = (0, firewheel.turned);
        for _ in 0..400 {
            firewheel.draw(&mut canvas, &scene(&sound, 0.2));
            if firewheel.turned < before {
                rounds += 1;
            }
            before = firewheel.turned;
            assert!((0.0..1.0).contains(&firewheel.turned));
            assert!(
                firewheel
                    .turns
                    .iter()
                    .all(|turned| (-1.0..2.0).contains(turned))
            );
        }
        assert!(rounds >= 9, "the wheel went round {rounds} times");
    }

    #[test]
    fn a_beat_throws_sparks_outward_and_they_burn_out() {
        let mut sound = steady(|_| 0.8);
        let mut firewheel = Firewheel::default();
        burn(&mut firewheel, &sound, 30, 1.0 / 60.0);
        assert!(
            firewheel.sparks.is_empty(),
            "sparks with no beat and no treble"
        );

        (sound.beat, sound.beats) = (1.0, sound.beats + 1);
        burn(&mut firewheel, &sound, 1, 1.0 / 60.0);
        let thrown = firewheel.sparks.len();
        assert!(thrown >= 10, "{thrown} sparks from a full beat");
        for spark in &firewheel.sparks {
            // It is outside the disc, which the beat has swollen to 34 pixels from the
            // middle to its edge, and flies away from the middle. It has flown for one
            // picture, a pixel and a half at the least.
            let (off_x, off_y) = (spark.x - 100.0, spark.y - 100.0);
            assert!(off_x.hypot(off_y) > 35.5, "a spark at {off_x}, {off_y}");
            assert!(off_x * spark.across + off_y * spark.down > 0.0);
        }
        // The beat is counted once, however long its pulse lasts.
        let then: Vec<(f32, f32, f32, f32)> = (firewheel.sparks.iter())
            .map(|spark| (spark.x, spark.y, spark.across, spark.down))
            .collect();
        burn(&mut firewheel, &sound, 6, 1.0 / 60.0);
        assert_eq!(firewheel.sparks.len(), thrown);
        // In that tenth of a second each spark went the way it was going, a little less
        // far than at the speed it had, since it slows. And its glow is going.
        for (spark, was) in firewheel.sparks.iter().zip(&then) {
            for (moved, speed) in [(spark.x - was.0, was.2), (spark.y - was.1, was.3)] {
                let (least, most) = (0.85 * speed * 0.1, 1.001 * speed * 0.1);
                assert!(
                    (least.min(most) - 0.01..least.max(most) + 0.01).contains(&moved),
                    "{moved} pixels at {speed} a second"
                );
            }
            // The longest-lived loses its glow in `SPARK_LIFE` seconds, and the
            // shortest-lived in four tenths of that. Seven pictures have gone by.
            let lost = 1.0 - spark.glow;
            let (least, most) = (7.0 / 60.0 / SPARK_LIFE, 7.0 / 60.0 / (0.4 * SPARK_LIFE));
            assert!(
                (least - 0.001..most + 0.001).contains(&lost),
                "a spark lost {lost} of its glow"
            );
        }

        // The longest-lived glows for `SPARK_LIFE` seconds: 66 pictures.
        sound.beat = 0.0;
        burn(&mut firewheel, &sound, 62, 1.0 / 60.0);
        assert!(firewheel.sparks.is_empty(), "sparks that never go out");
    }

    #[test]
    fn more_sparks_come_from_where_the_fire_burns_strongly() {
        let bands = busy_sound().bands.len();
        // Loud low notes, which burn under the disc, and nothing over it but embers.
        let mut sound = steady(|band| if band < bands / 2 { 0.9 } else { 0.0 });
        let mut firewheel = Firewheel::default();
        burn(&mut firewheel, &sound, 60, 1.0 / 60.0);
        (sound.beat, sound.beats) = (1.0, sound.beats + 1);
        burn(&mut firewheel, &sound, 1, 1.0 / 60.0);
        let below = firewheel
            .sparks
            .iter()
            .filter(|spark| spark.y > 100.0)
            .count();
        let above = firewheel.sparks.len() - below;
        assert!(
            below > 10 && below > 2 * above,
            "{below} sparks under the disc, {above} over it"
        );
    }

    #[test]
    fn a_tall_picture_has_as_many_sparks_as_a_wide_one_with_as_big_a_fire() {
        // The sparks a full beat throws in a picture of this size.
        let thrown_in = |width: usize, height: usize| {
            let mut sound = steady(|_| 0.8);
            let mut firewheel = Firewheel::default();
            let mut canvas = Canvas::new(width, height);
            for _ in 0..30 {
                firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
            }
            (sound.beat, sound.beats) = (1.0, sound.beats + 1);
            firewheel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
            firewheel.sparks.len() as f32
        };
        let (tall, wide) = (thrown_in(101, 301), thrown_in(301, 101));
        assert!(wide >= 10.0, "{wide} sparks in the wide picture");
        assert!(
            (tall / wide - 1.0).abs() < 0.3,
            "{tall} sparks in the tall picture, {wide} in the wide one"
        );
        // A fire twice the size throws twice as many.
        let big = thrown_in(601, 201);
        assert!(
            (big / wide - 2.0).abs() < 0.5,
            "{big} sparks in the big picture, {wide} in the small one"
        );
    }

    #[test]
    fn treble_keeps_a_few_sparks_flying() {
        let mut sound = steady(|_| 0.8);
        sound.treble = 1.0;
        let mut firewheel = Firewheel::default();
        burn(&mut firewheel, &sound, 60, 1.0 / 60.0);
        assert!((3..MOST_SPARKS).contains(&firewheel.sparks.len()));
    }
}
