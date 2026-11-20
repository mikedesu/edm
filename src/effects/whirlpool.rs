//! The vortex the other way round: the waveform is a ring out at the edge of the picture, and
//! every picture flows inward and round from the one before, turning faster the nearer the
//! middle it gets. Three lights ride on the ring, one each for the bass, the middle and the
//! treble, and the flow draws them out into arms that wind down into the dark.

use std::f32::consts::TAU;

use super::{Effect, Scene, keep};
use crate::analysis::WAVE_LEN;
use crate::canvas::{Canvas, hsv, scale};

/// Points the ring is drawn with.
const POINTS: usize = 320;

/// Samples of the waveform that go round half the ring. The other half mirrors them, so that
/// the ring closes without a jump.
const SPAN: usize = WAVE_LEN / 2;

/// The ring is an oval that fits the picture. How far out it lies, as a share of the way
/// from the middle to the edge, and how far the waveform pushes it in and out, as a share of
/// that.
const RING: f32 = 0.84;
const SWING: f32 = 0.13;

/// Seconds the trail takes to fade most of the way.
const TRAIL: f32 = 1.5;

/// How fast the picture shrinks toward the middle, as a share of its size each second: at
/// rest, and what full bass and a full beat add.
const SINK: f32 = 0.8;
const SINK_BASS: f32 = 0.7;
const SINK_BEAT: f32 = 1.4;

/// How fast the picture turns at its edge, in radians each second: at rest, and what full
/// middle adds.
const TURN: f32 = 1.1;
const TURN_MID: f32 = 1.0;

/// How much faster the picture turns toward the middle. At a share `r` of the way out it
/// turns `1 + WIND / (r + CORE)` times as fast as `TURN` says.
const WIND: f32 = 0.6;
const CORE: f32 = 0.2;

/// Turns of the colour wheel the ring goes through each second, and from one side of it to
/// the other.
const DRIFT: f32 = 0.11;
const SPREAD: f32 = 0.35;

/// How bright the ring is drawn, in its colour and in the white line over it: at rest, and
/// what a full beat adds.
const COLOUR: f32 = 0.38;
const COLOUR_BEAT: f32 = 0.5;
const WHITE: f32 = 0.06;
const WHITE_BEAT: f32 = 0.25;

/// The lights on the ring: how bright one is at full level, how big it is as a share of the
/// picture's height, and how fast they go round the ring, in turns each second.
const LIGHT: f32 = 0.5;
const LIGHT_SIZE: f32 = 0.035;
const LIGHT_SPIN: f32 = 0.05;

#[derive(Default)]
pub struct Whirlpool {
    /// The picture drawn last time.
    last: Option<Canvas>,
    hue: f32,
    /// How far round the ring the lights have gone, in turns.
    spin: f32,
}

impl Effect for Whirlpool {
    fn name(&self) -> &'static str {
        "whirlpool"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        let (sound, dt) = (scene.sound, scene.dt);
        let centre = ((width - 1) as f32 / 2.0, (height - 1) as f32 / 2.0);
        // From the middle to the edge is 1 both ways, so that a circle of the workings is an
        // oval in the picture, as wide as the picture is.
        let reach = (centre.0.max(0.5), centre.1.max(0.5));

        // Each pixel takes its light from a point further out and a little way back round,
        // so what was drawn before moves inward and turns. With no picture of its own to go
        // on, as when another effect was showing, this one starts from what is there.
        let last = match self.last.take() {
            Some(last) if last.width() == width && last.height() == height => last,
            _ => canvas.clone(),
        };
        let sink = (dt * (SINK + SINK_BASS * sound.bass + SINK_BEAT * sound.beat)).exp();
        let turn = dt * (TURN + TURN_MID * sound.mid);
        let kept = keep(dt, TRAIL);
        for y in 0..height {
            let down = (y as f32 - centre.1) / reach.1;
            for x in 0..width {
                let across = (x as f32 - centre.0) / reach.0;
                let out = (across * across + down * down).sqrt();
                // A small turn is near enough a step sideways, made good so that the
                // distance from the middle comes out right.
                let angle = turn * (1.0 + WIND / (out + CORE));
                let stretch = sink / (1.0 + angle * angle).sqrt();
                let from_across = (across + down * angle) * stretch;
                let from_down = (down - across * angle) * stretch;
                let light = last.sample(
                    centre.0 + from_across * reach.0,
                    centre.1 + from_down * reach.1,
                );
                canvas.pixels_mut()[y * width + x] = scale(light, kept);
            }
        }

        let place = |round: f32, out: f32| {
            let (sin, cos) = (round * TAU).sin_cos();
            (
                centre.0 + reach.0 * out * cos,
                centre.1 + reach.1 * out * sin,
            )
        };
        let point = |index: usize| {
            let round = index as f32 / POINTS as f32;
            // From 0 up to 1 and back down again, once round the ring.
            let mirrored = 1.0 - (2.0 * round - 1.0).abs();
            let position = mirrored * (SPAN - 1) as f32;
            let before = (position as usize).min(SPAN - 2);
            let share = position - before as f32;
            let value =
                |channel: &[f32]| channel[before] * (1.0 - share) + channel[before + 1] * share;
            let wave = (value(&sound.left) + value(&sound.right)) / 2.0;
            (
                place(round, RING * (1.0 + SWING * wave)),
                self.hue + mirrored * SPREAD,
            )
        };
        let white = scale([1.0; 3], WHITE + WHITE_BEAT * sound.beat);
        for index in 0..POINTS {
            let ((from, hue), (to, _)) = (point(index), point(index + 1));
            let colour = hsv(hue, 0.85, COLOUR + COLOUR_BEAT * sound.beat);
            canvas.line(from, to, colour);
            canvas.line(from, to, white);
        }

        // The three lights, a third of the way round from each other.
        let size = (height as f32 * LIGHT_SIZE).max(1.0);
        let reach_of_light = (size * 2.5).ceil() as i32;
        for (light, level) in [sound.bass, sound.mid, sound.treble]
            .into_iter()
            .enumerate()
        {
            let third = light as f32 / 3.0;
            let (middle_x, middle_y) = place(self.spin + third, RING);
            let colour = hsv(self.hue + 0.5 + third, 0.75, LIGHT * level);
            for y in -reach_of_light..=reach_of_light {
                for x in -reach_of_light..=reach_of_light {
                    // As round on screen as the shape of a pixel lets it be.
                    let off = (x as f32 * scene.pixel_aspect).hypot(y as f32) / size;
                    let share = (-off * off).exp();
                    canvas.add(
                        middle_x.round() as i32 + x,
                        middle_y.round() as i32 + y,
                        scale(colour, share),
                    );
                }
            }
        }

        self.hue = (self.hue + dt * DRIFT).rem_euclid(1.0);
        self.spin = (self.spin + dt * LIGHT_SPIN).rem_euclid(1.0);
        self.last = Some(canvas.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;
    use crate::effects::testing::busy_sound;

    /// A sound with a flat wave and nothing else going on.
    fn quiet() -> Analysis {
        let mut sound = busy_sound();
        sound.left.fill(0.0);
        sound.right.fill(0.0);
        (sound.bass, sound.mid, sound.treble, sound.beat) = (0.0, 0.0, 0.0, 0.0);
        sound
    }

    fn scene(sound: &Analysis, dt: f32) -> Scene<'_> {
        Scene {
            dt,
            sound,
            pixel_aspect: 0.75,
        }
    }

    /// How far from the middle a pixel is, as a share of the way to the edge.
    fn out(x: usize, y: usize, width: usize, height: usize) -> f32 {
        let across = (x as f32 - (width - 1) as f32 / 2.0) / ((width - 1) as f32 / 2.0);
        let down = (y as f32 - (height - 1) as f32 / 2.0) / ((height - 1) as f32 / 2.0);
        across.hypot(down)
    }

    #[test]
    fn the_ring_is_an_oval_that_fits_the_picture() {
        let sound = quiet();
        let mut canvas = Canvas::new(201, 81);
        Whirlpool::default().draw(&mut canvas, &scene(&sound, 0.0));
        // Every lit pixel is on the ring.
        let mut lit = 0;
        for y in 0..81 {
            for x in 0..201 {
                if canvas.pixels()[y * 201 + x].iter().sum::<f32>() > 0.05 {
                    lit += 1;
                    let out = out(x, y, 201, 81);
                    assert!((out - RING).abs() < 0.08, "light {out} of the way out");
                }
            }
        }
        assert!(lit > 300, "{lit} pixels of ring");
        // It reaches the same share of the way to the edge across as down.
        let lit_at = |x: usize, y: usize| canvas.pixels()[y * 201 + x].iter().sum::<f32>() > 0.05;
        let columns: Vec<usize> = (0..201).filter(|&x| lit_at(x, 40)).collect();
        let rows: Vec<usize> = (0..81).filter(|&y| lit_at(100, y)).collect();
        assert!(
            (columns[0] as f32 - (100.0 - 84.0)).abs() <= 1.5,
            "{columns:?}"
        );
        assert!((rows[0] as f32 - (40.0 - 33.6)).abs() <= 1.5, "{rows:?}");
    }

    #[test]
    fn what_was_drawn_before_moves_inward_and_fades() {
        let sound = quiet();
        let mut whirlpool = Whirlpool::default();
        let mut canvas = Canvas::new(201, 201);
        // A dot of light half way out, where the ring is not.
        canvas.add(150, 100, [50.0; 3]);
        // The light inside a share of the way out, and the brightest pixel there.
        let inside = |canvas: &Canvas, within: f32| -> (f32, f32) {
            let pixels = canvas.pixels();
            (0..201 * 201)
                .filter(|index| out(index % 201, index / 201, 201, 201) < within)
                .map(|index| pixels[index][0])
                .fold((0.0, 0.0), |(total, most), light| {
                    (total + light, light.max(most))
                })
        };
        assert_eq!(inside(&canvas, 0.45).0, 0.0);
        for _ in 0..30 {
            whirlpool.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        // It started half way out. Half a second on it has sunk by a third of that, to a
        // third of the way out, and lost a quarter of its light.
        let (moved, brightest) = inside(&canvas, 0.45);
        assert!(moved > 10.0, "{moved} of the dot's light is within 0.45");
        assert!(
            inside(&canvas, 0.25).0 < 0.05 * moved,
            "it fell straight in"
        );
        assert!(
            (0.5..36.0).contains(&brightest),
            "its brightest point is {brightest}"
        );
    }

    #[test]
    fn the_picture_turns_faster_toward_the_middle() {
        // How far round a dot has gone after a quarter of a second, in radians.
        let turned = |start: usize| {
            let sound = quiet();
            let mut whirlpool = Whirlpool::default();
            let mut canvas = Canvas::new(201, 201);
            canvas.add(start as i32, 100, [50.0; 3]);
            for _ in 0..15 {
                whirlpool.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
            }
            // The middle of the dot's light, leaving out the ring.
            let (mut across, mut down, mut total) = (0.0, 0.0, 0.0);
            for y in 0..201 {
                for x in 0..201 {
                    if out(x, y, 201, 201) < 0.65 {
                        let light = canvas.pixels()[y * 201 + x][0];
                        across += light * (x as f32 - 100.0);
                        down += light * (y as f32 - 100.0);
                        total += light;
                    }
                }
            }
            assert!(total > 10.0, "the dot has gone");
            (down / total).atan2(across / total).abs()
        };
        let (outer, inner) = (turned(160), turned(120));
        assert!(outer > 0.2, "the outer dot turned {outer}");
        assert!(
            inner > 1.3 * outer,
            "{inner} near the middle, {outer} further out"
        );
    }

    #[test]
    fn a_light_on_the_ring_shines_with_its_part_of_the_sound() {
        let lit = |bass: f32| {
            let mut sound = quiet();
            sound.bass = bass;
            let mut canvas = Canvas::new(200, 80);
            Whirlpool::default().draw(&mut canvas, &scene(&sound, 0.0));
            // The light for the bass starts at the right-hand end of the ring.
            let at = (99.5 + 99.5 * RING).round() as usize;
            canvas.pixels()[40 * 200 + at].iter().sum::<f32>()
        };
        assert!(lit(1.0) > lit(0.0) + 0.5);
    }
}
