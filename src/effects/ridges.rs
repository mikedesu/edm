//! The spectrum as a range of hills. Each moment of sound is one ridge, drawn as a line: low
//! notes on the left, high ones on the right, and the louder a note the higher the ridge
//! stands there. The ridge in front is the sound as it is now. Behind it the ridges of a
//! moment ago move away toward the horizon, each one hiding what is behind it.

use std::collections::VecDeque;
use std::f32::consts::TAU;

use super::bars::{GLOW, HEAT, SKY_LOW, SKY_TOP};
use super::view::{View, covered, touched};
use super::{Effect, Scene};
use crate::analysis::Analysis;
use crate::canvas::{Canvas, Rgb, mix, scale};

/// Ridges that stand behind the front one, and the points a ridge is drawn through.
const RIDGES: usize = 24;
const POINTS: usize = 129;

/// Ridges that leave the front each second.
const RIDGE_RATE: f32 = 7.0;

/// Where things come out in the picture, as shares of its height from the top: the horizon,
/// and the foot of the front ridge.
const HORIZON: f32 = 0.10;
const FRONT_FOOT: f32 = 0.97;

/// How wide the front ridge comes out, as a share of the picture's width. Its ends are flat
/// and out of sight.
const SPAN: f32 = 1.12;

/// The scene is measured in heights of the tallest ridge. How high the eye is, how far from
/// it the front ridge stands, and how far one ridge is from the next.
const EYE: f32 = 1.7;
const NEAR: f32 = 4.0;
const ROOM: f32 = 0.4;

/// The share of a ridge at each end where it sinks to the ground, and how many times its
/// line is smoothed, each time by taking in a little of the points either side.
const SINK: f32 = 0.14;
const SMOOTH: usize = 2;

/// Ridges nearer than this share of the way to the far end have a line twice as thick.
const THICK: f32 = 0.45;

/// How far the eye wanders to each side, as a share of a ridge's width, and the seconds it
/// takes to go there and back.
const SWAY: f32 = 0.03;
const SWAY_TIME: f32 = 29.0;

/// The colour a ridge is filled with under its line, in front and at the far end. The far
/// ones are paler, as hills are in haze.
const BODY_NEAR: Rgb = [0.012, 0.010, 0.035];
const BODY_FAR: Rgb = [0.085, 0.035, 0.150];

/// How bright the line of a ridge is: in front at rest, the share of that left at the far
/// end, and what a full beat adds.
const LINE: f32 = 0.9;
const LINE_FAR: f32 = 0.3;
const LINE_BEAT: f32 = 0.5;

/// How many ridges from the far end the ridges begin to dissolve.
const DISSOLVE: f32 = 2.0;

type Ridge = [f32; POINTS];

#[derive(Default)]
pub struct Ridges {
    /// The ridges behind the front one, the newest first.
    ridges: VecDeque<Ridge>,
    /// How far the newest of those has moved away from the front, as a share of the room
    /// between two ridges.
    moved: f32,
    /// Seconds drawn so far, wrapped round at the time the eye takes to sway.
    time: f32,
    /// Room to work in: where the points of a ridge come out in the picture.
    places: Vec<(f32, f32)>,
}

/// The ridge of a sound: how high it stands at each of its points, from 0 to 1.
fn ridge_of(sound: &Analysis) -> Ridge {
    let mut ridge: Ridge = std::array::from_fn(|point| {
        let along = point as f32 / (POINTS - 1) as f32;
        // The notes fill the ridge between the two ends that sink.
        let note = (along - SINK) / (1.0 - 2.0 * SINK);
        // From 0 at an end to 1 where the sinking stops, eased so that the ridge leaves the
        // ground and reaches its height without a kink.
        let risen = (along.min(1.0 - along) / SINK).clamp(0.0, 1.0);
        let risen = risen * risen * (3.0 - 2.0 * risen);
        sound.band_at(note.clamp(0.0, 1.0)).clamp(0.0, 1.0) * risen
    });
    for _ in 0..SMOOTH {
        let before = ridge;
        for point in 1..POINTS - 1 {
            ridge[point] = (before[point - 1] + 2.0 * before[point] + before[point + 1]) / 4.0;
        }
    }
    ridge
}

/// How one ridge is to be drawn.
struct Look {
    /// How far away it stands.
    far: f32,
    /// The colour it is filled with under its line.
    body: Rgb,
    /// How bright its line is, and how solid the whole ridge: 1 hides what is behind it.
    light: f32,
    solid: f32,
    /// Whether its line is drawn twice as thick.
    thick: bool,
}

impl Ridges {
    /// Draw one ridge: its body first, which hides what was drawn before, then its line.
    /// `width` is that of a ridge in the scene.
    fn draw_ridge(
        &mut self,
        canvas: &mut Canvas,
        view: &View,
        ridge: &Ridge,
        width: f32,
        look: Look,
    ) {
        let (wide, tall) = (canvas.width(), canvas.height());
        let Look {
            far,
            body,
            light,
            solid,
            thick,
        } = look;
        self.places.clear();
        self.places
            .extend(ridge.iter().enumerate().map(|(point, &height)| {
                let x = (point as f32 / (POINTS - 1) as f32 - 0.5) * width;
                (view.across(x, far), view.down(height, far))
            }));
        let foot = view.down(0.0, far);

        // The body: under each stretch of the line, down to the foot of the ridge.
        for (from, to) in self.places.iter().zip(&self.places[1..]) {
            for x in touched(from.0, to.0, wide) {
                // Columns are filled where their middle lies in the stretch, so that two
                // stretches never fill the same one.
                let along = (x as f32 - from.0) / (to.0 - from.0).max(1e-6);
                if !(0.0..1.0).contains(&along) {
                    continue;
                }
                let top = from.1 + (to.1 - from.1) * along;
                for y in touched(top, foot, tall) {
                    let pixel = &mut canvas.pixels_mut()[y * wide + x];
                    *pixel = mix(*pixel, body, covered(y, top, foot) * solid);
                }
            }
        }

        // The line, coloured by how high it stands.
        for (point, (from, to)) in self.places.iter().zip(&self.places[1..]).enumerate() {
            let height = (ridge[point] + ridge[point + 1]) / 2.0;
            let colour = scale(HEAT.at(height), light * solid);
            canvas.line(*from, *to, colour);
            if thick {
                // A second line just under the first, over the ridge's own body.
                canvas.line((from.0, from.1 + 0.8), (to.0, to.1 + 0.8), colour);
            }
        }
    }
}

impl Effect for Ridges {
    fn name(&self) -> &'static str {
        "ridges"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        let (sound, dt) = (scene.sound, scene.dt);
        let (wide, tall) = (width as f32, height as f32);

        // The front ridge leaves a copy of itself behind at a steady pace, and the copies
        // move away.
        let front = ridge_of(sound);
        self.moved += dt * RIDGE_RATE;
        while self.moved >= 1.0 {
            self.moved -= 1.0;
            self.ridges.push_front(front);
            self.ridges.truncate(RIDGES);
        }
        self.time = (self.time + dt).rem_euclid(SWAY_TIME);

        let horizon = tall * HORIZON;
        let focal = tall * (FRONT_FOOT - HORIZON) * NEAR / EYE;
        let scene_width = SPAN * wide * scene.pixel_aspect * NEAR / focal;
        let view = View {
            centre: (wide - 1.0) / 2.0,
            horizon,
            focal,
            aspect: scene.pixel_aspect,
            eye: SWAY * scene_width * (self.time / SWAY_TIME * TAU).sin(),
            height: EYE,
        };

        // The sky down to the horizon and the ground below it, both lit by the bass where
        // they meet.
        for y in 0..height {
            let from_horizon = (y as f32 - horizon).abs() / (tall * 0.12);
            let glow = scale(GLOW, sound.bass * (-from_horizon).exp());
            let ground = if (y as f32) < horizon {
                mix(SKY_TOP, SKY_LOW, y as f32 / horizon.max(1.0))
            } else {
                let near = (y as f32 - horizon) / (tall - horizon).max(1.0);
                scale(SKY_LOW, 0.7 - 0.6 * near)
            };
            let colour = [0, 1, 2].map(|part| ground[part] + glow[part]);
            canvas.pixels_mut()[y * width..(y + 1) * width].fill(colour);
        }

        // From the furthest ridge to the nearest, so that what is near hides what is far.
        let far_end = NEAR + RIDGES as f32 * ROOM;
        let lit = LINE + LINE_BEAT * sound.beat;
        let behind = self.ridges.len();
        for index in (0..=behind).rev() {
            // The last to be drawn is the front ridge itself.
            let (far, ridge) = match index.checked_sub(1) {
                Some(copy) => (NEAR + (copy as f32 + self.moved) * ROOM, self.ridges[copy]),
                None => (NEAR, front),
            };
            let away = ((far - NEAR) / (far_end - NEAR)).clamp(0.0, 1.0);
            let solid = ((far_end - far) / (DISSOLVE * ROOM)).clamp(0.0, 1.0);
            if solid <= 0.0 {
                continue;
            }
            let look = Look {
                far,
                body: mix(BODY_NEAR, BODY_FAR, away),
                light: lit * (1.0 - (1.0 - LINE_FAR) * away),
                solid,
                thick: away < THICK,
            };
            self.draw_ridge(canvas, &view, &ridge, scene_width, look);
        }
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
            pixel_aspect: 0.75,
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

    /// Whether a pixel shows the line of a ridge: the sky, the ground and the bodies of the
    /// ridges are all dark.
    fn line_at(canvas: &Canvas, x: usize, y: usize) -> bool {
        canvas.pixels()[y * canvas.width() + x].iter().sum::<f32>() > 0.33
    }

    /// The highest row of pixels in a column that shows a line.
    fn top_of(canvas: &Canvas, x: usize) -> Option<usize> {
        (0..canvas.height()).find(|&y| line_at(canvas, x, y))
    }

    #[test]
    fn a_ridge_is_highest_where_its_notes_are_loud_and_sinks_at_its_ends() {
        let bands = busy_sound().bands.len();
        // Low notes are on the left of a ridge, past the end that sinks.
        let low = ridge_of(&steady(|band| if band < bands / 4 { 0.8 } else { 0.0 }));
        assert!((low[POINTS / 4] - 0.8).abs() < 0.02, "{}", low[POINTS / 4]);
        assert_eq!(low[POINTS / 2], 0.0);
        assert_eq!(low[POINTS * 3 / 4], 0.0);
        // Both ends are on the ground however loud the sound, and between them the ridge
        // rises without a step.
        let full = ridge_of(&steady(|_| 1.0));
        assert!(full[0] < 0.01 && full[POINTS - 1] < 0.01);
        assert!((full[POINTS / 2] - 1.0).abs() < 1e-3);
        for point in 1..POINTS {
            assert!(
                (full[point] - full[point - 1]).abs() < 0.12,
                "a step at point {point}"
            );
        }
    }

    #[test]
    fn a_ridge_is_smoothed_without_losing_its_height() {
        // One band in sixteen is loud: a comb. Smoothed, its teeth are lower and wider, and
        // there is as much ridge as before.
        let comb = ridge_of(&steady(|band| if band % 16 == 8 { 1.0 } else { 0.0 }));
        let highest = comb.iter().fold(0.0f32, |most, &height| most.max(height));
        assert!(
            (0.3..0.9).contains(&highest),
            "the teeth stand {highest} high"
        );
        let flat = ridge_of(&steady(|_| 0.5));
        assert!((flat[POINTS / 2] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn the_front_ridge_stands_at_the_bottom_of_the_picture() {
        let bands = busy_sound().bands.len();
        let sound = steady(|band| if band < bands / 4 { 0.8 } else { 0.0 });
        let mut canvas = Canvas::new(200, 100);
        // No time passes, so the front ridge stands alone.
        Ridges::default().draw(&mut canvas, &scene(&sound, 0.0));
        // Its foot is at 97 rows of 100, and a full ridge would be 51 rows high. The low
        // notes are a quarter of the way along it.
        let (loud, quiet) = (top_of(&canvas, 55), top_of(&canvas, 150));
        assert!(
            loud.is_some_and(|top| (53..60).contains(&top)),
            "the ridge is at {loud:?} over the low notes"
        );
        assert!(
            quiet.is_some_and(|top| (95..99).contains(&top)),
            "the ridge is at {quiet:?} over the high notes"
        );
    }

    #[test]
    fn ridges_move_away_toward_the_horizon() {
        let mut ridges = Ridges::default();
        let mut canvas = Canvas::new(200, 100);
        let bands = busy_sound().bands.len();
        // One loud moment, then silence: flat ridges follow the one that stands up.
        let loud = steady(|band| if band < bands / 4 { 0.8 } else { 0.0 });
        ridges.draw(&mut canvas, &scene(&loud, 1.01 / RIDGE_RATE));
        assert_eq!(ridges.ridges.len(), 1);
        let silence = steady(|_| 0.0);
        let mut tops = Vec::new();
        for _ in 0..3 {
            for _ in 0..40 {
                ridges.draw(&mut canvas, &scene(&silence, 1.0 / 60.0));
            }
            tops.push(top_of(&canvas, 60).expect("the ridge has gone already"));
        }
        // Its top climbs toward the horizon, though the ridge itself gets lower.
        assert!(tops[0] > tops[1] && tops[1] > tops[2], "{tops:?}");

        // In the end it is gone, and no more ridges are kept than there is room for.
        for _ in 0..300 {
            ridges.draw(&mut canvas, &scene(&silence, 1.0 / 60.0));
        }
        assert_eq!(ridges.ridges.len(), RIDGES);
        let highest = (0..200).filter_map(|x| top_of(&canvas, x)).min();
        // Flat ridges reach up to the foot of the last one that still shows, which is under
        // the horizon at row 10.
        assert!(highest.is_some_and(|top| top > 25), "{highest:?}");
    }

    #[test]
    fn a_ridge_hides_the_ridges_behind_it() {
        let mut ridges = Ridges::default();
        let mut canvas = Canvas::new(200, 100);
        // A row of flat ridges, then a tall one in front of them.
        let silence = steady(|_| 0.0);
        for _ in 0..240 {
            ridges.draw(&mut canvas, &scene(&silence, 1.0 / 60.0));
        }
        let lines = |canvas: &Canvas| (60..97).filter(|&y| line_at(canvas, 100, y)).count();
        let before = lines(&canvas);
        assert!(before >= 8, "{before} flat ridges show in the middle");
        ridges.draw(&mut canvas, &scene(&steady(|_| 1.0), 0.0));
        let after = lines(&canvas);
        // Where the tall ridge stands, the flat ones behind it are gone.
        assert!(after <= 2, "{after} lines still show through it");
    }
}
