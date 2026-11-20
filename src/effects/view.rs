//! How a scene with depth is seen, for the effects that have one: where a point of it comes
//! out in the picture, and how to fill shapes with soft edges.
//!
//! The eye looks straight ahead and never tilts, so every upright edge stays upright in the
//! picture and every level edge that runs across stays level.

/// The eye and what it looks through.
#[derive(Clone, Copy)]
pub(super) struct View {
    /// The pixel straight ahead of the eye: across, and down. The second is the horizon.
    pub centre: f32,
    pub horizon: f32,
    /// Pixels of height that one unit of the scene comes out as at a distance of one.
    pub focal: f32,
    /// Width of a pixel over its height.
    pub aspect: f32,
    /// Where the eye is from side to side, and how high above the floor.
    pub eye: f32,
    pub height: f32,
}

impl View {
    /// The column of pixels for a point `x` to the right of the middle, `far` away.
    pub fn across(&self, x: f32, far: f32) -> f32 {
        self.centre + self.focal * (x - self.eye) / far / self.aspect
    }

    /// The row of pixels for a point `up` above the floor, `far` away.
    pub fn down(&self, up: f32, far: f32) -> f32 {
        self.horizon + self.focal * (self.height - up) / far
    }

    /// How high above the floor the point is that row `y` shows `far` away.
    pub fn up(&self, y: f32, far: f32) -> f32 {
        self.height - (y - self.horizon) * far / self.focal
    }
}

/// The pixels that the stretch from `from` to `to` touches. A pixel reaches half a pixel
/// either side of its whole number. None is outside `0..limit`.
pub(super) fn touched(from: f32, to: f32, limit: usize) -> std::ops::Range<usize> {
    let first = (from + 0.5).floor().max(0.0) as usize;
    let last = ((to + 0.5).floor() + 1.0).clamp(0.0, limit as f32) as usize;
    first.min(last)..last
}

/// How much of pixel `pixel` the stretch from `from` to `to` covers, from 0 to 1.
pub(super) fn covered(pixel: usize, from: f32, to: f32) -> f32 {
    (to.min(pixel as f32 + 0.5) - from.max(pixel as f32 - 0.5)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_puts_far_things_nearer_the_horizon_and_the_middle() {
        let view = View {
            centre: 100.0,
            horizon: 20.0,
            focal: 50.0,
            aspect: 0.5,
            eye: 0.0,
            height: 2.0,
        };
        // On the floor, one unit to the right: at a distance of one, and of two.
        assert_eq!((view.across(1.0, 1.0), view.down(0.0, 1.0)), (200.0, 120.0));
        assert_eq!((view.across(1.0, 2.0), view.down(0.0, 2.0)), (150.0, 70.0));
        // A point as high as the eye is on the horizon however far away.
        assert_eq!(view.down(2.0, 1.0), 20.0);
        assert_eq!(view.down(2.0, 7.0), 20.0);
        // From a row of pixels back to a height.
        assert!((view.up(view.down(0.4, 1.7), 1.7) - 0.4).abs() < 1e-5);
        // The eye moved to the right sees everything further left.
        let moved = View { eye: 0.5, ..view };
        assert_eq!(moved.across(1.0, 1.0), 150.0);
        // A lower eye sees the floor nearer the horizon.
        let low = View {
            height: 1.0,
            ..view
        };
        assert_eq!(low.down(0.0, 1.0), 70.0);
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
}
