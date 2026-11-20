//! The spectrum as rows of blocks standing on a glossy floor, seen from in front and a little
//! above. The front row is the sound as it is now. Behind it stand the rows of a moment ago,
//! moving away into the haze.
//!
//! The eye looks straight ahead and never tilts, so every upright edge stays upright in the
//! picture. That keeps the drawing simple: the front of a block is a plain rectangle, its top
//! is cut by level lines and its side by upright ones.

use std::collections::VecDeque;
use std::f32::consts::TAU;

use super::bars::{GLOW, HEAT, SKY_LOW, SKY_TOP};
use super::{Effect, Scene};
use crate::canvas::{Canvas, Rgb, mix, scale};

/// Blocks in a row, and rows that stand behind the front one. A row is as far from the next
/// as a block is from the one beside it.
const BLOCKS: usize = 32;
const ROWS: usize = 22;

/// Rows that leave the front each second.
const ROW_RATE: f32 = 9.0;

/// Where things come out in the picture, as shares of its height from the top: the horizon,
/// and the foot of the front row.
const HORIZON: f32 = 0.08;
const FRONT_FOOT: f32 = 0.90;

/// How wide the front row comes out, as a share of the picture's width.
const SPAN: f32 = 1.0;

/// The scene is measured in heights of the tallest block. How high the eye is, and how far
/// from it the front row stands. The eye looks down on the blocks, so that the rows behind
/// show over the front one.
const EYE: f32 = 2.0;
const NEAR: f32 = 2.0;

/// How much of the room from one block to the next a block fills, across and in depth.
const FILL: f32 = 0.72;

/// How bright the top and the side of a block are, against its front.
const TOP: f32 = 1.35;
const SIDE: f32 = 0.5;

/// How far the eye wanders to each side, as a share of the row's width, and the seconds it
/// takes to go there and back.
const SWAY: f32 = 0.03;
const SWAY_TIME: f32 = 23.0;

/// The share of its light a block has lost to the haze at the far end, and how many rows
/// from the end the blocks begin to dissolve.
const HAZE: f32 = 0.75;
const DISSOLVE: f32 = 2.5;

/// How bright the floor shows what stands on it.
const GLOSS: f32 = 0.28;

/// How bright the blocks are: at rest, and what a full beat adds.
const LIT: f32 = 0.85;
const LIT_BEAT: f32 = 0.35;

/// How the scene is seen: where a point of it comes out in the picture.
struct View {
    /// The pixel straight ahead of the eye: across, and down. The second is the horizon.
    centre: f32,
    horizon: f32,
    /// Pixels of height that one unit of the scene comes out as at a distance of one.
    focal: f32,
    /// Width of a pixel over its height.
    aspect: f32,
    /// Where the eye is, from side to side.
    eye: f32,
}

impl View {
    /// The column of pixels for a point `x` to the right of the middle, `far` away.
    fn across(&self, x: f32, far: f32) -> f32 {
        self.centre + self.focal * (x - self.eye) / far / self.aspect
    }

    /// The row of pixels for a point `up` above the floor, `far` away.
    fn down(&self, up: f32, far: f32) -> f32 {
        self.horizon + self.focal * (EYE - up) / far
    }

    /// How high above the floor the point is that row `y` shows `far` away.
    fn up(&self, y: f32, far: f32) -> f32 {
        EYE - (y - self.horizon) * far / self.focal
    }
}

/// The pixels that the stretch from `from` to `to` touches. A pixel reaches half a pixel
/// either side of its whole number. None is outside `0..limit`.
fn touched(from: f32, to: f32, limit: usize) -> std::ops::Range<usize> {
    let first = (from + 0.5).floor().max(0.0) as usize;
    let last = ((to + 0.5).floor() + 1.0).clamp(0.0, limit as f32) as usize;
    first.min(last)..last
}

/// How much of pixel `pixel` the stretch from `from` to `to` covers, from 0 to 1.
fn covered(pixel: usize, from: f32, to: f32) -> f32 {
    (to.min(pixel as f32 + 0.5) - from.max(pixel as f32 - 0.5)).clamp(0.0, 1.0)
}

/// One block of a row, ready to draw.
struct Block {
    /// Its left and right sides, to the right of the middle of the scene.
    left: f32,
    right: f32,
    /// How far away its front and its back are.
    front: f32,
    back: f32,
    height: f32,
    /// How bright it is, and how solid: 1 hides what is behind it.
    light: f32,
    solid: f32,
}

impl Block {
    /// The colour of the block at a height above the floor.
    fn colour(&self, up: f32) -> Rgb {
        scale(HEAT.at(up.clamp(0.0, 1.0)), self.light)
    }

    /// The front, and under it what the floor shows of it.
    fn draw_front(&self, canvas: &mut Canvas, view: &View) {
        let (width, height) = (canvas.width(), canvas.height());
        let (left, right) = (
            view.across(self.left, self.front),
            view.across(self.right, self.front),
        );
        let (top, foot) = (
            view.down(self.height, self.front),
            view.down(0.0, self.front),
        );
        let columns = touched(left, right, width);

        // The floor mirrors the front upside down, fainter the further from the foot.
        let depth = (foot - top).max(1e-3);
        for y in touched(foot, foot + depth, height) {
            let below = ((y as f32 - foot) / depth).clamp(0.0, 1.0);
            let gloss = GLOSS * (1.0 - below).powi(2) * covered(y, foot, foot + depth) * self.solid;
            let colour = scale(self.colour(self.height * below), gloss);
            for x in columns.clone() {
                canvas.add(x as i32, y as i32, scale(colour, covered(x, left, right)));
            }
        }

        for y in touched(top, foot, height) {
            let colour = self.colour(view.up(y as f32, self.front));
            let cover = covered(y, top, foot) * self.solid;
            for x in columns.clone() {
                let pixel = &mut canvas.pixels_mut()[y * width + x];
                *pixel = mix(*pixel, colour, cover * covered(x, left, right));
            }
        }
    }

    /// The top, which shows as long as the eye is higher than the block.
    fn draw_top(&self, canvas: &mut Canvas, view: &View) {
        if self.height >= EYE {
            return;
        }
        let (width, height) = (canvas.width(), canvas.height());
        let colour = scale(self.colour(self.height), TOP);
        let (far_edge, near_edge) = (
            view.down(self.height, self.back),
            view.down(self.height, self.front),
        );
        for y in touched(far_edge, near_edge, height) {
            // How far away the part of the top is that this row of pixels shows.
            let far = (view.focal * (EYE - self.height) / (y as f32 - view.horizon).max(1e-3))
                .clamp(self.front, self.back);
            let (left, right) = (view.across(self.left, far), view.across(self.right, far));
            let cover = covered(y, far_edge, near_edge) * self.solid;
            for x in touched(left, right, width) {
                let pixel = &mut canvas.pixels_mut()[y * width + x];
                *pixel = mix(*pixel, colour, cover * covered(x, left, right));
            }
        }
    }

    /// The side that faces the eye, if the block stands to one side of it.
    fn draw_side(&self, canvas: &mut Canvas, view: &View) {
        let side = if self.left > view.eye {
            self.left
        } else if self.right < view.eye {
            self.right
        } else {
            return;
        };
        let (width, height) = (canvas.width(), canvas.height());
        let (near_edge, far_edge) = (view.across(side, self.front), view.across(side, self.back));
        let (from, to) = (near_edge.min(far_edge), near_edge.max(far_edge));
        for x in touched(from, to, width) {
            // How far away the part of the side is that this column of pixels shows.
            let off = (x as f32 - view.centre) * view.aspect;
            let far = if off.abs() < 1e-3 {
                self.back
            } else {
                (view.focal * (side - view.eye) / off).clamp(self.front, self.back)
            };
            let (top, foot) = (view.down(self.height, far), view.down(0.0, far));
            let cover = covered(x, from, to) * self.solid;
            for y in touched(top, foot, height) {
                let colour = scale(self.colour(view.up(y as f32, far)), SIDE);
                let pixel = &mut canvas.pixels_mut()[y * width + x];
                *pixel = mix(*pixel, colour, cover * covered(y, top, foot));
            }
        }
    }
}

#[derive(Default)]
pub struct Bars3d {
    /// The heights of the blocks of the rows behind the front one, the newest first.
    rows: VecDeque<[f32; BLOCKS]>,
    /// How far the newest of those rows has moved away from the front, as a share of the
    /// room between two rows.
    moved: f32,
    /// Seconds drawn so far, wrapped round at the time the eye takes to sway.
    time: f32,
}

impl Bars3d {
    /// The heights of the front row: each block takes the level of the bands it stands for.
    fn front_row(bands: &[f32]) -> [f32; BLOCKS] {
        std::array::from_fn(|block| {
            let (from, to) = (
                block * bands.len() / BLOCKS,
                ((block + 1) * bands.len() / BLOCKS).max(block * bands.len() / BLOCKS + 1),
            );
            let of_block = &bands[from.min(bands.len())..to.min(bands.len())];
            let level = of_block.iter().sum::<f32>() / of_block.len().max(1) as f32;
            level.clamp(0.0, 1.0)
        })
    }
}

impl Effect for Bars3d {
    fn name(&self) -> &'static str {
        "bars3d"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        let (sound, dt) = (scene.sound, scene.dt);
        let (wide, tall) = (width as f32, height as f32);

        // The front row leaves a copy of itself behind at a steady pace, and the copies
        // move away.
        let front = Self::front_row(&sound.bands);
        self.moved += dt * ROW_RATE;
        while self.moved >= 1.0 {
            self.moved -= 1.0;
            self.rows.push_front(front);
            self.rows.truncate(ROWS);
        }
        self.time = (self.time + dt).rem_euclid(SWAY_TIME);

        // The view. The horizon and the foot of the front row fix how far a unit of height
        // reaches, and the width of the front row fixes how wide the scene is.
        let horizon = tall * HORIZON;
        let focal = tall * (FRONT_FOOT - HORIZON) * NEAR / EYE;
        let scene_width = SPAN * wide * scene.pixel_aspect * NEAR / focal;
        let view = View {
            centre: (wide - 1.0) / 2.0,
            horizon,
            focal,
            aspect: scene.pixel_aspect,
            eye: SWAY * scene_width * (self.time / SWAY_TIME * TAU).sin(),
        };

        // The sky down to the horizon and the floor below it, both lit by the bass where
        // they meet.
        for y in 0..height {
            let from_horizon = (y as f32 - horizon).abs() / (tall * 0.12);
            let glow = scale(GLOW, sound.bass * (-from_horizon).exp());
            let ground = if (y as f32) < horizon {
                mix(SKY_TOP, SKY_LOW, y as f32 / horizon.max(1.0))
            } else {
                let near = (y as f32 - horizon) / (tall - horizon).max(1.0);
                scale(SKY_LOW, 0.8 - 0.55 * near)
            };
            let colour = [0, 1, 2].map(|part| ground[part] + glow[part]);
            canvas.pixels_mut()[y * width..(y + 1) * width].fill(colour);
        }

        // Rows from the furthest to the nearest, so that what is near hides what is far.
        // Within a row the blocks furthest to the side come first: the next one in can hide
        // part of a block's side.
        let pitch = scene_width / BLOCKS as f32;
        let far_end = NEAR + ROWS as f32 * pitch;
        let lit = LIT + LIT_BEAT * sound.beat;
        let mut order: Vec<usize> = (0..BLOCKS).collect();
        let middle_of = |block: usize| (block as f32 + 0.5) * pitch - scene_width / 2.0;
        order.sort_by(|&a, &b| {
            let (a, b) = (
                (middle_of(a) - view.eye).abs(),
                (middle_of(b) - view.eye).abs(),
            );
            b.total_cmp(&a)
        });
        let rows_behind = (0..self.rows.len()).rev().map(|row| {
            let far = NEAR + (row as f32 + self.moved) * pitch;
            (far, &self.rows[row])
        });
        for (far, heights) in rows_behind.chain(std::iter::once((NEAR, &front))) {
            let away = ((far - NEAR) / (far_end - NEAR)).clamp(0.0, 1.0);
            let solid = ((far_end - far) / (DISSOLVE * pitch)).clamp(0.0, 1.0);
            for &block in &order {
                let middle = middle_of(block);
                let block = Block {
                    left: middle - pitch * FILL / 2.0,
                    right: middle + pitch * FILL / 2.0,
                    front: far,
                    back: far + pitch * FILL,
                    height: heights[block],
                    light: lit * (1.0 - HAZE * away),
                    solid,
                };
                if block.height <= 0.0 || solid <= 0.0 {
                    continue;
                }
                block.draw_side(canvas, &view);
                block.draw_top(canvas, &view);
                block.draw_front(canvas, &view);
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

    /// A sound that does nothing but hold its bands where they are.
    fn steady(bands: impl Fn(usize) -> f32) -> Analysis {
        let mut sound = busy_sound();
        for (band, level) in sound.bands.iter_mut().enumerate() {
            *level = bands(band);
        }
        (sound.bass, sound.mid, sound.treble, sound.beat) = (0.0, 0.0, 0.0, 0.0);
        sound
    }

    /// Whether a pixel shows a block rather than sky or floor: those are dark.
    fn block_at(canvas: &Canvas, x: usize, y: usize) -> bool {
        canvas.pixels()[y * canvas.width() + x].iter().sum::<f32>() > 0.5
    }

    #[test]
    fn the_view_puts_far_things_nearer_the_horizon_and_the_middle() {
        let view = View {
            centre: 100.0,
            horizon: 20.0,
            focal: 50.0,
            aspect: 0.5,
            eye: 0.0,
        };
        // On the floor, one unit to the right: at a distance of one, and of two.
        assert_eq!(
            (view.across(1.0, 1.0), view.down(0.0, 1.0)),
            (200.0, 20.0 + 50.0 * EYE)
        );
        assert_eq!(
            (view.across(1.0, 2.0), view.down(0.0, 2.0)),
            (150.0, 20.0 + 25.0 * EYE)
        );
        // A point as high as the eye is on the horizon however far away.
        assert_eq!(view.down(EYE, 1.0), 20.0);
        assert_eq!(view.down(EYE, 7.0), 20.0);
        // From a row of pixels back to a height.
        assert!((view.up(view.down(0.4, 1.7), 1.7) - 0.4).abs() < 1e-5);
        // The eye moved to the right sees everything further left.
        let moved = View { eye: 0.5, ..view };
        assert_eq!(moved.across(1.0, 1.0), 150.0);
    }

    #[test]
    fn a_stretch_covers_the_pixels_it_touches_in_proportion() {
        assert_eq!(touched(2.0, 4.0, 100), 2..5);
        assert_eq!(touched(-3.0, 1.2, 100), 0..2);
        assert_eq!(touched(97.0, 300.0, 100), 97..100);
        assert_eq!(touched(200.0, 300.0, 100), 100..100);
        assert_eq!(covered(3, 2.0, 4.0), 1.0);
        assert_eq!(covered(2, 2.0, 4.0), 0.5);
        assert_eq!(covered(4, 2.0, 4.25), 0.75);
        assert_eq!(covered(9, 2.0, 4.0), 0.0);
        // The shares of a stretch add up to its length.
        let total: f32 = touched(1.3, 6.8, 100)
            .map(|pixel| covered(pixel, 1.3, 6.8))
            .sum();
        assert!((total - 5.5).abs() < 1e-5);
    }

    #[test]
    fn a_louder_band_makes_a_taller_block_in_the_front_row() {
        let bands = busy_sound().bands.len();
        let sound = steady(|band| if band >= bands * 3 / 4 { 0.9 } else { 0.15 });
        let mut canvas = Canvas::new(200, 100);
        // No time passes, so the front row stands alone.
        Bars3d::default().draw(&mut canvas, &scene(&sound, 0.0));
        // The foot of the front row is at 90 rows of 100 and a full block is 41 rows tall.
        // Half way up, only the loud blocks on the right are there.
        let row = 90 - 20;
        assert!(!(0..146).any(|x| block_at(&canvas, x, row)));
        assert!((155..200).any(|x| block_at(&canvas, x, row)));
        // Low down, they all are.
        assert!((0..100).any(|x| block_at(&canvas, x, 87)));
        // Nothing reaches above the horizon.
        assert!(!(0..200).any(|x| block_at(&canvas, x, 5)));
    }

    #[test]
    fn rows_move_away_from_the_front_and_get_smaller() {
        let mut bars = Bars3d::default();
        let mut canvas = Canvas::new(200, 100);
        // One loud moment, then silence: the row it leaves behind is all there is to see.
        bars.draw(&mut canvas, &scene(&steady(|_| 0.8), 1.01 / ROW_RATE));
        assert_eq!(bars.rows.len(), 1);
        let silence = steady(|_| 0.0);
        let mut seen = Vec::new();
        for _ in 0..3 {
            for _ in 0..20 {
                bars.draw(&mut canvas, &scene(&silence, 1.0 / 60.0));
            }
            // The rows of pixels and the columns that show a block.
            let rows: Vec<usize> = (0..100)
                .filter(|&y| (0..200).any(|x| block_at(&canvas, x, y)))
                .collect();
            let columns: Vec<usize> = (0..200)
                .filter(|&x| (0..100).any(|y| block_at(&canvas, x, y)))
                .collect();
            assert!(!rows.is_empty(), "the row has gone already");
            seen.push((
                rows[rows.len() - 1],
                columns[columns.len() - 1] - columns[0],
            ));
        }
        // Its foot climbs toward the horizon and it gets narrower.
        assert!(seen[0].0 > seen[1].0 && seen[1].0 > seen[2].0, "{seen:?}");
        assert!(seen[0].1 > seen[1].1 && seen[1].1 > seen[2].1, "{seen:?}");

        // In the end it is gone, and no more rows are kept than there is room for.
        for _ in 0..120 {
            bars.draw(&mut canvas, &scene(&silence, 1.0 / 60.0));
        }
        assert!(!(0..100).any(|y| (0..200).any(|x| block_at(&canvas, x, y))));
        assert_eq!(bars.rows.len(), ROWS);
    }

    #[test]
    fn a_block_to_one_side_shows_the_side_that_faces_the_eye() {
        let view = View {
            centre: 99.5,
            horizon: 22.0,
            focal: 60.0,
            aspect: 1.0,
            eye: 0.0,
        };
        let block = Block {
            left: 0.5,
            right: 0.8,
            front: 2.0,
            back: 3.0,
            height: 0.6,
            light: 1.0,
            solid: 1.0,
        };
        let mut canvas = Canvas::new(200, 100);
        block.draw_side(&mut canvas, &view);
        // The left side runs from the front edge at column 114.5 back to 109.5.
        let lit: Vec<usize> = (0..200)
            .filter(|&x| (0..100).any(|y| canvas.pixels()[y * 200 + x] != [0.0; 3]))
            .collect();
        assert_eq!((lit[0], lit[lit.len() - 1]), (110, 114));

        // A block straight ahead shows neither side.
        let ahead = Block {
            left: -0.2,
            right: 0.2,
            ..block
        };
        let mut canvas = Canvas::new(200, 100);
        ahead.draw_side(&mut canvas, &view);
        assert!(canvas.pixels().iter().all(|&pixel| pixel == [0.0; 3]));
    }
}
