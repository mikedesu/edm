//! Visuals that move to music. Each one is written once against a [`Canvas`] and a [`Scene`],
//! and knows nothing of terminals or sound devices.

mod bars;
mod fall;
mod scope;
mod vortex;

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
    ]
}

/// Share of its brightness that light keeps after `dt` seconds, when it takes `seconds` to
/// fade most of the way: to about a third.
fn keep(dt: f32, seconds: f32) -> f32 {
    (-dt / seconds).exp()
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
}
