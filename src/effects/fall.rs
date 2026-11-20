//! The spectrum over time. Each moment is a column of colour, low notes at the bottom, and the
//! past drifts away to the left.

use super::{Effect, Scene};
use crate::canvas::{Canvas, Gradient};

/// The colour of a level of loudness, from nothing to full.
const HEAT: Gradient = Gradient(&[
    (0.0, [0.00, 0.00, 0.00]),
    (0.18, [0.03, 0.02, 0.22]),
    (0.40, [0.38, 0.04, 0.50]),
    (0.62, [0.88, 0.14, 0.30]),
    (0.82, [1.00, 0.58, 0.10]),
    (1.0, [1.00, 1.00, 0.75]),
]);

/// Columns the picture moves each second.
const SPEED: f32 = 40.0;

#[derive(Default)]
pub struct Fall {
    /// Columns the picture should have moved by now and has not: less than one.
    owed: f32,
}

impl Effect for Fall {
    fn name(&self) -> &'static str {
        "fall"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        self.owed += scene.dt * SPEED;
        let columns = (self.owed as usize).min(width);
        self.owed = self.owed.fract();
        if columns == 0 {
            return;
        }

        let sound = scene.sound;
        for y in 0..height {
            let row = &mut canvas.pixels_mut()[y * width..(y + 1) * width];
            row.copy_within(columns.., 0);
            let pitch = 1.0 - y as f32 / (height - 1).max(1) as f32;
            let colour = HEAT.at(sound.band_at(pitch));
            row[width - columns..].fill(colour);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::BLACK;
    use crate::effects::testing::busy_sound;

    fn scene(sound: &crate::analysis::Analysis, dt: f32) -> Scene<'_> {
        Scene {
            dt,
            sound,
            pixel_aspect: 0.75,
        }
    }

    #[test]
    fn the_newest_sound_is_on_the_right_and_the_past_moves_left() {
        let mut sound = busy_sound();
        sound.bands.fill(1.0);
        let mut fall = Fall::default();
        let mut canvas = Canvas::new(100, 10);
        // A tenth of a second at forty columns a second is four columns.
        fall.draw(&mut canvas, &scene(&sound, 0.1));
        let row = &canvas.pixels()[..100];
        assert!(row[..96].iter().all(|&pixel| pixel == BLACK));
        assert!(row[96..].iter().all(|&pixel| pixel == [1.0, 1.0, 0.75]));

        sound.bands.fill(0.0);
        fall.draw(&mut canvas, &scene(&sound, 0.1));
        let row = &canvas.pixels()[..100];
        assert!(row[92..96].iter().all(|&pixel| pixel == [1.0, 1.0, 0.75]));
        assert!(row[96..].iter().all(|&pixel| pixel == BLACK));
    }

    #[test]
    fn low_notes_are_at_the_bottom() {
        let mut sound = busy_sound();
        sound.bands.fill(0.0);
        sound.bands[0] = 1.0;
        let mut canvas = Canvas::new(10, 20);
        Fall::default().draw(&mut canvas, &scene(&sound, 0.1));
        let lit = |y: usize| canvas.pixels()[y * 10 + 9].iter().sum::<f32>();
        assert!(lit(19) > 2.0);
        assert_eq!(lit(0), 0.0);
    }

    #[test]
    fn time_that_does_not_fill_a_column_is_carried_over() {
        let sound = busy_sound();
        let mut fall = Fall::default();
        let mut canvas = Canvas::new(50, 4);
        // A sixtieth of a second is two thirds of a column.
        for _ in 0..60 {
            fall.draw(&mut canvas, &scene(&sound, 1.0 / 60.0));
        }
        let filled = canvas.pixels()[..50]
            .iter()
            .filter(|&&pixel| pixel != BLACK)
            .count();
        assert!(
            (39..=41).contains(&filled),
            "{filled} columns after a second"
        );
    }
}
