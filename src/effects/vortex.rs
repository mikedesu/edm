//! The waveform as a ring, with every picture flowing outward and round from the one before:
//! the ring leaves a spiralling tunnel of itself behind.

use std::f32::consts::TAU;

use super::{Effect, Scene, keep};
use crate::analysis::WAVE_LEN;
use crate::canvas::{Canvas, hsv, scale};

/// Points the ring is drawn with.
const POINTS: usize = 256;

/// Samples of the waveform that go round half the ring. The other half mirrors them, so that
/// the ring closes without a jump.
const SPAN: usize = WAVE_LEN / 2;

/// Seconds the trail takes to fade most of the way.
const TRAIL: f32 = 0.5;

/// How fast the picture grows outward, as a share of its size each second: at rest, and what
/// full bass and a full beat add.
const GROW: f32 = 0.55;
const GROW_BASS: f32 = 1.6;
const GROW_BEAT: f32 = 1.2;

/// How fast the picture turns, in radians each second: at rest, and what full middle adds.
const TURN: f32 = 0.35;
const TURN_MID: f32 = 0.9;

/// The radius of the ring as a share of the room there is: at rest, and what full bass adds.
const RADIUS: f32 = 0.30;
const RADIUS_BASS: f32 = 0.12;

/// How far the waveform pushes the ring in and out, as a share of its radius.
const SWING: f32 = 0.45;

/// Turns of the colour wheel the ring goes through each second, and from one side of it to
/// the other.
const DRIFT: f32 = 0.15;
const SPREAD: f32 = 0.5;

/// How bright the ring is drawn, in its colour and in the white line over it: at rest, and
/// what a full beat adds. The trail it leaves builds up to a few times as much.
const COLOUR: f32 = 0.45;
const COLOUR_BEAT: f32 = 0.6;
const WHITE: f32 = 0.12;
const WHITE_BEAT: f32 = 0.35;

/// Light added to the middle of the ring with every picture: at rest, and what a full beat
/// adds. Nothing flows away from the very middle, so a little goes a long way.
const CORE: f32 = 0.006;
const CORE_BEAT: f32 = 0.05;

#[derive(Default)]
pub struct Vortex {
    /// The picture drawn last time.
    last: Option<Canvas>,
    hue: f32,
    /// The angle the ring starts at.
    turn: f32,
}

impl Effect for Vortex {
    fn name(&self) -> &'static str {
        "vortex"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        let (sound, dt, aspect) = (scene.sound, scene.dt, scene.pixel_aspect);
        let centre = ((width - 1) as f32 / 2.0, (height - 1) as f32 / 2.0);
        let room = (centre.0 * aspect).min(centre.1);
        let radius = room * (RADIUS + RADIUS_BASS * sound.bass);

        // Each pixel takes its light from a point nearer the centre and a little way back
        // round, so what was drawn before moves outward and turns. Distances are measured as
        // they are on screen, where a pixel is not square. With no picture of its own to go
        // on, as when another effect was showing, this one starts from what is there.
        let last = match self.last.take() {
            Some(last) if last.width() == width && last.height() == height => last,
            _ => canvas.clone(),
        };
        let grow = 1.0 + dt * (GROW + GROW_BASS * sound.bass + GROW_BEAT * sound.beat);
        let (sin, cos) = (dt * (TURN + TURN_MID * sound.mid)).sin_cos();
        let kept = keep(dt, TRAIL);
        let core = hsv(self.hue + 0.5, 0.6, CORE + CORE_BEAT * sound.beat);
        for y in 0..height {
            for x in 0..width {
                let (across, down) = ((x as f32 - centre.0) * aspect, y as f32 - centre.1);
                let from_across = (across * cos + down * sin) / grow;
                let from_down = (down * cos - across * sin) / grow;
                let light = last.sample(centre.0 + from_across / aspect, centre.1 + from_down);
                // The glow in the middle is strongest at the centre and gone at the ring.
                let inward = (1.0 - across.hypot(down) / radius.max(1.0)).max(0.0);
                let glow = inward * inward;
                canvas.pixels_mut()[y * width + x] =
                    [0, 1, 2].map(|part| light[part] * kept + core[part] * glow);
            }
        }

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
            let reach = radius * (1.0 + SWING * wave);
            let (sin, cos) = (self.turn + round * TAU).sin_cos();
            let place = (centre.0 + reach * cos / aspect, centre.1 + reach * sin);
            (place, self.hue + mirrored * SPREAD)
        };
        let white = scale([1.0; 3], WHITE + WHITE_BEAT * sound.beat);
        for index in 0..POINTS {
            let ((from, hue), (to, _)) = (point(index), point(index + 1));
            let colour = hsv(hue, 0.85, COLOUR + COLOUR_BEAT * sound.beat);
            canvas.line(from, to, colour);
            canvas.line(from, to, white);
        }

        self.hue += dt * DRIFT;
        self.turn += dt * 0.25;
        self.last = Some(canvas.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::testing::{busy_sound, light, run};

    #[test]
    fn the_ring_is_drawn_about_the_middle_and_is_round_on_screen() {
        let mut sound = busy_sound();
        // A flat wave gives a plain circle.
        sound.left.fill(0.0);
        sound.right.fill(0.0);
        sound.bass = 0.0;
        let mut canvas = Canvas::new(200, 90);
        let scene = Scene {
            dt: 0.0,
            sound: &sound,
            pixel_aspect: 0.5,
        };
        Vortex::default().draw(&mut canvas, &scene);

        // The ring is far brighter than the glow inside it.
        let lit = |x: usize, y: usize| canvas.pixels()[y * 200 + x].iter().sum::<f32>() > 0.2;
        let columns: Vec<usize> = (0..200).filter(|&x| (0..90).any(|y| lit(x, y))).collect();
        let rows: Vec<usize> = (0..90).filter(|&y| (0..200).any(|x| lit(x, y))).collect();
        let (left, right) = (columns[0] as f32, columns[columns.len() - 1] as f32);
        let (top, bottom) = (rows[0] as f32, rows[rows.len() - 1] as f32);
        assert!(
            ((left + right) / 2.0 - 99.5).abs() <= 1.0,
            "{left}..{right}"
        );
        assert!(
            ((top + bottom) / 2.0 - 44.5).abs() <= 1.0,
            "{top}..{bottom}"
        );
        // Pixels half as wide as they are tall: the circle spans twice as many of them across.
        let (across, down) = (right - left, bottom - top);
        assert!(
            (across / down - 2.0).abs() < 0.15,
            "{across} across, {down} down"
        );
    }

    #[test]
    fn what_was_drawn_before_moves_outward_and_fades() {
        // A quiet sound, so that the ring stays small and its trail is slow.
        let mut sound = busy_sound();
        sound.left.fill(0.0);
        sound.right.fill(0.0);
        (sound.bass, sound.mid, sound.beat) = (0.0, 0.0, 0.0);
        let scene = Scene {
            dt: 1.0 / 60.0,
            sound: &sound,
            pixel_aspect: 1.0,
        };
        // A dot of light, well outside the ring.
        let mut vortex = Vortex::default();
        let mut canvas = Canvas::new(201, 201);
        canvas.add(170, 100, [50.0; 3]);
        let far = |canvas: &Canvas, from: usize| -> f32 {
            let pixels = canvas.pixels();
            (0..201 * 201)
                .filter(|index| {
                    let (x, y) = ((index % 201) as f32 - 100.0, (index / 201) as f32 - 100.0);
                    x.hypot(y) >= from as f32
                })
                .map(|index| pixels[index][0])
                .sum()
        };
        assert_eq!(far(&canvas, 75), 0.0);
        for _ in 0..12 {
            vortex.draw(&mut canvas, &scene);
        }
        // It started seventy pixels out. A fifth of a second on, it is more than five pixels
        // further out.
        let moved = far(&canvas, 75);
        assert!(
            moved > 20.0,
            "{moved} of the dot's light is beyond 75 pixels"
        );
        // Nowhere is it as bright as it was: it has faded by a third, and spread as well.
        let brightest = canvas
            .pixels()
            .iter()
            .fold(0.0f32, |brightest, pixel| brightest.max(pixel[0]));
        assert!(
            (0.5..34.0).contains(&brightest),
            "its brightest point is {brightest}"
        );
    }

    #[test]
    fn a_beat_lights_the_middle() {
        let frames = |beat: f32| {
            let mut sound = busy_sound();
            sound.beat = beat;
            let mut vortex = Vortex::default();
            let mut canvas = Canvas::new(120, 60);
            for _ in 0..10 {
                let scene = Scene {
                    dt: 1.0 / 60.0,
                    sound: &sound,
                    pixel_aspect: 0.75,
                };
                vortex.draw(&mut canvas, &scene);
            }
            canvas.pixels()[30 * 120 + 60].iter().sum::<f32>()
        };
        assert!(frames(1.0) > 4.0 * frames(0.0));
        assert!(light(&run(&mut Vortex::default(), 120, 60, 10)) > 0.0);
    }
}
