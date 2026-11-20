//! A flight down a tube. The wall carries the spectrum: round the tube are the notes, low
//! ones at the bottom and high ones at the top, and along it is time. The sound of this
//! moment is painted on the wall at the far end and flies past as a ring. The bass sets the
//! speed of the flight, the middle rolls the tube, and a beat lights it up.

use std::f32::consts::TAU;

use super::{Effect, Scene};
use crate::analysis::BANDS;
use crate::canvas::{Canvas, Gradient, Rgb};

/// The colour of the wall by the level painted on it. A band at full level is 1. Only the
/// ring that a beat leaves is above that, and it has a colour that nothing else on the wall
/// has, so that it stands out however dim the distance makes it.
const WALL: Gradient = Gradient(&[
    (0.00, [0.00, 0.00, 0.00]),
    (0.18, [0.03, 0.02, 0.22]),
    (0.40, [0.38, 0.04, 0.50]),
    (0.62, [0.88, 0.14, 0.30]),
    (0.85, [1.00, 0.58, 0.10]),
    (1.00, [1.00, 0.86, 0.30]),
    (BRIGHTEST, [0.40, 0.92, 1.00]),
]);

/// The highest level there is a colour for.
const BRIGHTEST: f32 = 1.4;

/// Rings of the wall that are kept. A power of two.
const RINGS: usize = 256;

/// How far along the tube the eye sees, in rings, and how far away the ring is that fills
/// the picture from top to bottom.
const FAR: f32 = 160.0;
const NEAR: f32 = 18.0;

/// How fast the flight is, in rings each second: at rest, and what full bass and a full beat
/// add.
const SPEED: f32 = 165.0;
const SPEED_BASS: f32 = 200.0;
const SPEED_BEAT: f32 = 170.0;

/// How fast the tube rolls, in turns each second: at rest, and what full middle adds.
const ROLL: f32 = 0.02;
const ROLL_MID: f32 = 0.10;

/// The tube is twisted, so that a note runs along it in a spiral. The twist sways one way
/// and the other: how far round the far end is turned at most, in turns, and the seconds
/// one sway takes.
const TWIST: f32 = 0.35;
const TWIST_TIME: f32 = 31.0;

/// Ribs run round the wall, so that the flight shows even while a note is held. How many
/// rings from one rib to the next, and the share of its light the wall loses between them
/// where it is nearest.
const RIB: f32 = 6.0;
const RIB_DARK: f32 = 0.45;

/// How the far end is lost in the dark: the light left is the share of the way from the far
/// end to the eye, to this power.
const MURK: f32 = 1.6;

/// A beat leaves a bright ring on the wall, which comes flying past a moment later. A full
/// beat lifts every band there all the way to the highest level. How many rings long it is.
const BEAT_RING_LENGTH: usize = 5;

/// The level the wall is painted with where there is no sound, so that the tube and its
/// ribs can be made out in silence.
const BARE: f32 = 0.14;

/// How bright the whole tube is: at rest, and what a full beat adds at once.
const LIT: f32 = 0.85;
const LIT_BEAT: f32 = 0.4;

/// Steps of colour the levels are shown in.
const SHADES: usize = 256;

/// What does not change from one picture to the next for a pixel.
#[derive(Clone, Copy)]
struct Seen {
    /// How far round the tube the pixel looks, in turns.
    round: f32,
    /// How far along the tube it looks, in rings.
    along: f32,
    /// The share of the wall's light that reaches the eye from there.
    clear: f32,
}

pub struct Tunnel {
    /// The size and pixel shape the table below was worked out for.
    laid_out: (usize, usize, f32),
    seen: Vec<Seen>,
    /// The levels painted on the wall, ring after ring. A ring is found by its number,
    /// wrapped round at `RINGS`.
    wall: Vec<[f32; BANDS]>,
    /// How far the eye has flown, in rings, wrapped round at `RINGS`.
    flown: f32,
    /// How far the tube has rolled, in turns, and how far through its sway the twist is.
    rolled: f32,
    sway: f32,
    /// The count of beats when the last picture was drawn, the rings still to paint of the
    /// bright ring of the last beat, and how strong that beat was.
    beats: Option<u64>,
    ring_left: usize,
    ring_strength: f32,
    /// The colours of the levels from none to full.
    shades: Vec<Rgb>,
}

impl Default for Tunnel {
    fn default() -> Self {
        Self {
            laid_out: (0, 0, 0.0),
            seen: Vec::new(),
            wall: vec![[0.0; BANDS]; RINGS],
            flown: 0.0,
            rolled: 0.0,
            sway: 0.0,
            beats: None,
            ring_left: 0,
            ring_strength: 0.0,
            shades: (0..SHADES)
                .map(|shade| WALL.at(shade as f32 / (SHADES - 1) as f32 * BRIGHTEST))
                .collect(),
        }
    }
}

impl Tunnel {
    /// Work out where each pixel looks.
    fn lay_out(&mut self, width: usize, height: usize, aspect: f32) {
        self.laid_out = (width, height, aspect);
        let centre = ((width - 1) as f32 / 2.0, (height - 1) as f32 / 2.0);
        // The tube is round on screen, and a ring `NEAR` away just fills the height.
        let reach = (height as f32 / 2.0).max(1.0);
        self.seen.clear();
        for y in 0..height {
            for x in 0..width {
                let (across, down) = ((x as f32 - centre.0) * aspect, y as f32 - centre.1);
                let out = across.hypot(down) / reach;
                let along = (NEAR / out.max(1e-3)).min(FAR);
                self.seen.push(Seen {
                    // From the bottom, where the low notes are, round by the right.
                    round: across.atan2(down) / TAU,
                    along,
                    clear: (1.0 - along / FAR).max(0.0).powf(MURK),
                });
            }
        }
    }

    /// The level painted on the wall at a point: `along` rings from the start of the wall
    /// and `round` turns from the bottom of the tube.
    fn level_at(&self, along: f32, round: f32) -> f32 {
        // The notes run up one side of the tube and down the other, so that the wall has
        // no seam.
        let turn = round.rem_euclid(1.0);
        let note = (1.0 - (2.0 * turn - 1.0).abs()) * (BANDS - 1) as f32;
        let band = (note as usize).min(BANDS - 2);
        let band_share = note - band as f32;
        let ring = along as usize;
        let ring_share = along - ring as f32;
        let (here, next) = (
            &self.wall[ring & (RINGS - 1)],
            &self.wall[(ring + 1) & (RINGS - 1)],
        );
        let at = |ring: &[f32; BANDS]| ring[band] + (ring[band + 1] - ring[band]) * band_share;
        at(here) + (at(next) - at(here)) * ring_share
    }
}

impl Effect for Tunnel {
    fn name(&self) -> &'static str {
        "tunnel"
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

        // Fly on, and paint the sound of this moment on each ring that comes into sight at
        // the far end.
        let speed = SPEED + SPEED_BASS * sound.bass + SPEED_BEAT * sound.beat;
        let before = (self.flown + FAR) as usize;
        self.flown += (dt * speed).min(RINGS as f32 / 2.0);
        let now = (self.flown + FAR) as usize;
        if self.beats.is_some_and(|before| sound.beats > before) {
            (self.ring_left, self.ring_strength) = (BEAT_RING_LENGTH, sound.beat);
        }
        self.beats = Some(sound.beats);
        // The ring at the very end is painted again with every picture until the next one
        // comes into sight, and only then is it counted off the bright ring.
        for ring in before + 1..=now + 1 {
            let lifted = if self.ring_left > 0 {
                self.ring_strength.clamp(0.0, 1.0)
            } else {
                0.0
            };
            if ring <= now {
                self.ring_left = self.ring_left.saturating_sub(1);
            }
            let painted = &mut self.wall[ring & (RINGS - 1)];
            for (level, band) in painted.iter_mut().zip(&sound.bands) {
                let band = BARE + (1.0 - BARE) * band.clamp(0.0, 1.0);
                *level = band + (BRIGHTEST - band) * lifted;
            }
        }
        self.flown = self.flown.rem_euclid(RINGS as f32);
        self.rolled = (self.rolled + dt * (ROLL + ROLL_MID * sound.mid)).rem_euclid(1.0);
        self.sway = (self.sway + dt / TWIST_TIME).rem_euclid(1.0);
        let twist = TWIST * (self.sway * TAU).sin() / FAR;

        let lit = LIT + LIT_BEAT * sound.beat;
        for (pixel, seen) in canvas.pixels_mut().iter_mut().zip(&self.seen) {
            if seen.clear <= 0.0 {
                *pixel = [0.0; 3];
                continue;
            }
            let along = self.flown + seen.along;
            let round = seen.round + self.rolled + twist * seen.along;
            let level = self.level_at(along, round);
            // Darkest half way between two ribs. Far away the ribs are too close together
            // to tell apart, and are let fade out with the rest.
            let rib = (along / RIB).fract() - 0.5;
            let ribbed = 1.0 - RIB_DARK * seen.clear * (1.0 - 4.0 * rib * rib);
            let shade = (level / BRIGHTEST * (SHADES - 1) as f32) as usize;
            let shade = self.shades[shade.min(SHADES - 1)];
            let light = lit * seen.clear * ribbed;
            *pixel = shade.map(|part| part * light);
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
            pixel_aspect: 1.0,
        }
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

    fn light_at(canvas: &Canvas, x: usize, y: usize) -> f32 {
        canvas.pixels()[y * canvas.width() + x].iter().sum()
    }

    #[test]
    fn a_pixel_looks_further_down_the_tube_the_nearer_the_middle_it_is() {
        let mut tunnel = Tunnel::default();
        tunnel.lay_out(201, 101, 1.0);
        let seen = |x: usize, y: usize| tunnel.seen[y * 201 + x];
        // At the top and bottom edges the ring `NEAR` away is seen, and half way in from
        // there one twice as far away.
        assert!((seen(100, 0).along - NEAR / (50.0 / 50.5)).abs() < 1e-3);
        assert!((seen(100, 25).along - NEAR * 50.5 / 25.0).abs() < 1e-3);
        // As far out to the side as up, it is the same ring: the tube is round.
        assert!((seen(150, 50).along - seen(100, 0).along).abs() < 1e-3);
        // In the very middle is the far end, in the dark.
        assert_eq!(seen(100, 50).along, FAR);
        assert_eq!(seen(100, 50).clear, 0.0);
        assert!(seen(100, 0).clear > seen(100, 25).clear && seen(100, 25).clear > 0.0);
        // Straight down is the start of a turn, and to the right a quarter of one.
        assert!(seen(100, 90).round.abs() < 1e-6);
        assert!((seen(190, 50).round - 0.25).abs() < 1e-6);
    }

    #[test]
    fn low_notes_are_at_the_bottom_of_the_tube_and_high_ones_at_the_top() {
        let low = steady(|band| if band < 12 { 1.0 } else { 0.0 });
        let mut tunnel = Tunnel::default();
        let mut canvas = Canvas::new(201, 101);
        // Long enough for the wall to be painted all the way to the eye, without rolling
        // far.
        for _ in 0..180 {
            tunnel.draw(&mut canvas, &scene(&low, 1.0 / 60.0));
        }
        // Two rows of pixels in from the edge, where a rib does not hide it. The twist
        // turns the wall a little, so look a few pixels either side.
        let bottom = (90..=110)
            .map(|x| light_at(&canvas, x, 95))
            .fold(0.0, f32::max);
        let top = (90..=110)
            .map(|x| light_at(&canvas, x, 5))
            .fold(0.0, f32::max);
        let side = (40..=60)
            .map(|y| light_at(&canvas, 195, y))
            .fold(0.0, f32::max);
        assert!(bottom > 1.0, "the low notes show {bottom} at the bottom");
        // Elsewhere there is only the bare wall, which is dim.
        assert!(
            top < 0.3 && side < 0.3,
            "{top} at the top, {side} at the side"
        );
        assert!(top > 0.0 && side > 0.0, "the bare wall does not show");
    }

    #[test]
    fn a_sound_starts_at_the_far_end_and_flies_past() {
        let mut tunnel = Tunnel::default();
        let mut canvas = Canvas::new(201, 101);
        let loud = steady(|_| 1.0);
        // How far out from the middle the light reaches along the row through it.
        let reach = |canvas: &Canvas| {
            (101..201)
                .filter(|&x| light_at(canvas, x, 50) > 0.1)
                .map(|x| x - 100)
                .max()
                .unwrap_or(0)
        };
        // The far end is lost in the dark, so it takes a moment to show at all.
        for _ in 0..18 {
            tunnel.draw(&mut canvas, &scene(&loud, 1.0 / 60.0));
        }
        let early = reach(&canvas);
        assert!(
            (1..30).contains(&early),
            "after a moment it reaches {early}"
        );
        for _ in 0..30 {
            tunnel.draw(&mut canvas, &scene(&loud, 1.0 / 60.0));
        }
        let later = reach(&canvas);
        assert!(later > early + 3, "{early}, then {later}");
        for _ in 0..120 {
            tunnel.draw(&mut canvas, &scene(&loud, 1.0 / 60.0));
        }
        assert_eq!(reach(&canvas), 100, "in the end it fills the tube");

        // Silence follows it out, from the middle.
        let silence = steady(|_| 0.0);
        for _ in 0..30 {
            tunnel.draw(&mut canvas, &scene(&silence, 1.0 / 60.0));
        }
        assert!(light_at(&canvas, 108, 50) < 0.05, "the middle is still lit");
        assert!(
            light_at(&canvas, 108, 50) > 0.0,
            "the bare wall does not show"
        );
        assert!(
            light_at(&canvas, 198, 50) > 0.1,
            "the edge has gone dark already"
        );
    }

    #[test]
    fn bass_makes_the_flight_faster() {
        let flown = |bass: f32| {
            let mut sound = steady(|_| 0.5);
            sound.bass = bass;
            let mut tunnel = Tunnel::default();
            let mut canvas = Canvas::new(60, 30);
            for _ in 0..30 {
                tunnel.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
            }
            tunnel.flown
        };
        assert!((flown(0.0) - SPEED / 2.0).abs() < 0.5);
        assert!(flown(1.0) > 2.0 * flown(0.0));
    }

    #[test]
    fn the_wall_wraps_round_without_losing_its_place() {
        let sound = steady(|band| band as f32 / BANDS as f32);
        let mut tunnel = Tunnel::default();
        let mut canvas = Canvas::new(120, 60);
        // Far more rings than are kept.
        for _ in 0..600 {
            tunnel.draw(&mut canvas, &scene(&sound, 1.0 / 30.0));
        }
        assert!((0.0..RINGS as f32).contains(&tunnel.flown));
        // Every ring in sight holds the sound, whichever way round its number has gone.
        for along in 0..FAR as usize {
            let level = tunnel.level_at(tunnel.flown + along as f32, 0.5);
            assert!(
                level > 0.9,
                "ring {along} from the eye holds {level} at the top"
            );
        }
    }
}
