//! A picture for effects to draw on, and the colours to draw with.
//!
//! Pixels hold light as fractions rather than bytes, so that an effect can add light to what
//! is there, fade it and stretch it without the steps of an 8-bit picture showing up.

/// A colour as red, green and blue, each from 0 for none to 1 for full. A pixel may hold more
/// than 1 while light is being added to it. What is over is cut off when the picture is shown.
pub type Rgb = [f32; 3];

pub const BLACK: Rgb = [0.0; 3];

/// `colour` at `share` of its brightness.
pub fn scale(colour: Rgb, share: f32) -> Rgb {
    colour.map(|part| part * share)
}

/// The colour `share` of the way from `from` to `to`.
pub fn mix(from: Rgb, to: Rgb, share: f32) -> Rgb {
    [0, 1, 2].map(|part| from[part] + (to[part] - from[part]) * share)
}

/// A colour by hue, saturation and brightness. The hue goes once round the colour wheel from
/// 0 to 1, red to red, and carries on round beyond that.
pub fn hsv(hue: f32, saturation: f32, value: f32) -> Rgb {
    let sector = hue.rem_euclid(1.0) * 6.0;
    // Each part rises and falls in turn as the hue goes round, a third of a turn apart.
    let part = |shift: f32| {
        let position = (sector + shift).rem_euclid(6.0);
        let level = (2.0 - (position - 3.0).abs()).clamp(0.0, 1.0);
        value * (1.0 - saturation * level)
    };
    [part(0.0), part(4.0), part(2.0)]
}

/// A run of colours to pick from by a number from 0 to 1.
pub struct Gradient(pub &'static [(f32, Rgb)]);

impl Gradient {
    /// The colour at `point`, blended from the stops on either side of it.
    pub fn at(&self, point: f32) -> Rgb {
        let stops = self.0;
        let after = stops.iter().position(|&(at, _)| at >= point);
        match after {
            Some(0) => stops[0].1,
            None => stops[stops.len() - 1].1,
            Some(index) => {
                let ((from_at, from), (to_at, to)) = (stops[index - 1], stops[index]);
                mix(from, to, (point - from_at) / (to_at - from_at))
            }
        }
    }
}

/// The whole number at or below `x`, for a number small enough to count pixels with.
fn floor(x: f32) -> isize {
    let cut = x as isize;
    // Cutting off the fraction rounds toward zero, which is one too high below zero.
    if (cut as f32) > x { cut - 1 } else { cut }
}

#[derive(Clone)]
pub struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<Rgb>,
}

impl Canvas {
    /// A black picture.
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![BLACK; width * height],
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// The pixels, row after row from the top.
    pub fn pixels(&self) -> &[Rgb] {
        &self.pixels
    }

    pub fn pixels_mut(&mut self) -> &mut [Rgb] {
        &mut self.pixels
    }

    /// Add light to one pixel. Points outside the picture are ignored.
    pub fn add(&mut self, x: i32, y: i32, colour: Rgb) {
        if let Some(pixel) = self.pixel_mut(x, y) {
            *pixel = [0, 1, 2].map(|part| pixel[part] + colour[part]);
        }
    }

    fn pixel_mut(&mut self, x: i32, y: i32) -> Option<&mut Rgb> {
        let inside = x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height;
        inside.then(|| &mut self.pixels[y as usize * self.width + x as usize])
    }

    /// Add light at a point that may lie between pixels: the four pixels around it share the
    /// light by how near they are. Pixel centres are at whole numbers.
    pub fn splat(&mut self, x: f32, y: f32, colour: Rgb) {
        // A pixel or more outside, none of the four is in the picture. Written this way
        // round, the check also turns away a place that is no number at all.
        let inside = x > -1.0 && y > -1.0 && x < self.width as f32 && y < self.height as f32;
        if !inside {
            return;
        }
        let (left, top) = (floor(x), floor(y));
        let (right_share, bottom_share) = (x - left as f32, y - top as f32);
        let (left, top) = (left as i32, top as i32);
        self.add(
            left,
            top,
            scale(colour, (1.0 - right_share) * (1.0 - bottom_share)),
        );
        self.add(
            left + 1,
            top,
            scale(colour, right_share * (1.0 - bottom_share)),
        );
        self.add(
            left,
            top + 1,
            scale(colour, (1.0 - right_share) * bottom_share),
        );
        self.add(left + 1, top + 1, scale(colour, right_share * bottom_share));
    }

    /// Add a line of light from one point to another. Every pixel of length gets `colour`.
    pub fn line(&mut self, from: (f32, f32), to: (f32, f32), colour: Rgb) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = dx.hypot(dy);
        // Two dabs to a pixel, each of half the light, leave no gaps and no bright knots.
        let dabs = (length * 2.0).ceil().max(1.0);
        let dab = scale(colour, length.max(0.5) / dabs);
        for step in 0..dabs as usize {
            let along = (step as f32 + 0.5) / dabs;
            self.splat(from.0 + dx * along, from.1 + dy * along, dab);
        }
    }

    /// The colour at a point that may lie between pixels, blended from the four around it.
    /// Outside the picture there is black.
    pub fn sample(&self, x: f32, y: f32) -> Rgb {
        // Effects call this for every pixel of every picture, so it is written for speed:
        // whole numbers are found without a call into the C library, and the usual case of
        // four pixels inside the picture is dealt with first.
        //
        // A pixel or more outside there is nothing to blend. Written this way round, the
        // check also turns away a place that is no number at all.
        let inside = x > -1.0 && y > -1.0 && x < self.width as f32 && y < self.height as f32;
        if !inside {
            return BLACK;
        }
        // From here on the whole numbers are from -1 to the last pixel.
        let (left, top) = (floor(x), floor(y));
        let (right_share, bottom_share) = (x - left as f32, y - top as f32);
        let (width, height) = (self.width as isize, self.height as isize);
        let four = if left >= 0 && top >= 0 && left + 1 < width && top + 1 < height {
            let upper = (top * width + left) as usize;
            let lower = upper + self.width;
            [
                self.pixels[upper],
                self.pixels[upper + 1],
                self.pixels[lower],
                self.pixels[lower + 1],
            ]
        } else {
            let at = |x: isize, y: isize| {
                if x >= 0 && y >= 0 && x < width && y < height {
                    self.pixels[(y * width + x) as usize]
                } else {
                    BLACK
                }
            };
            [
                at(left, top),
                at(left + 1, top),
                at(left, top + 1),
                at(left + 1, top + 1),
            ]
        };
        let upper = mix(four[0], four[1], right_share);
        let lower = mix(four[2], four[3], right_share);
        mix(upper, lower, bottom_share)
    }

    /// Write the picture as bytes of red, green, blue and alpha, cutting off light beyond full.
    pub fn write_rgba(&self, out: &mut [u8]) {
        assert_eq!(out.len(), self.pixels.len() * 4, "the buffer does not fit");
        for (bytes, pixel) in out.as_chunks_mut::<4>().0.iter_mut().zip(&self.pixels) {
            let [red, green, blue] = pixel.map(|part| (part.clamp(0.0, 1.0) * 255.0).round() as u8);
            *bytes = [red, green, blue, 255];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Rgb, b: Rgb) -> bool {
        (0..3).all(|part| (a[part] - b[part]).abs() < 1e-5)
    }

    #[test]
    fn hues_go_round_the_colour_wheel() {
        assert!(close(hsv(0.0, 1.0, 1.0), [1.0, 0.0, 0.0]));
        assert!(close(hsv(1.0 / 6.0, 1.0, 1.0), [1.0, 1.0, 0.0]));
        assert!(close(hsv(1.0 / 3.0, 1.0, 1.0), [0.0, 1.0, 0.0]));
        assert!(close(hsv(0.5, 1.0, 1.0), [0.0, 1.0, 1.0]));
        assert!(close(hsv(2.0 / 3.0, 1.0, 1.0), [0.0, 0.0, 1.0]));
        assert!(close(hsv(5.0 / 6.0, 1.0, 1.0), [1.0, 0.0, 1.0]));
        assert!(close(hsv(1.0, 1.0, 1.0), hsv(0.0, 1.0, 1.0)));
        assert!(close(hsv(-0.25, 1.0, 1.0), hsv(0.75, 1.0, 1.0)));
    }

    #[test]
    fn saturation_and_value_wash_out_and_dim() {
        assert!(close(hsv(0.3, 0.0, 0.5), [0.5, 0.5, 0.5]));
        assert!(close(hsv(0.0, 0.5, 1.0), [1.0, 0.5, 0.5]));
        assert!(close(hsv(0.0, 1.0, 0.25), [0.25, 0.0, 0.0]));
    }

    #[test]
    fn a_gradient_blends_between_its_stops() {
        let gradient = Gradient(&[
            (0.0, [0.0, 0.0, 0.0]),
            (0.5, [1.0, 0.0, 0.0]),
            (1.0, [1.0, 1.0, 0.0]),
        ]);
        assert!(close(gradient.at(0.0), [0.0, 0.0, 0.0]));
        assert!(close(gradient.at(0.25), [0.5, 0.0, 0.0]));
        assert!(close(gradient.at(0.75), [1.0, 0.5, 0.0]));
        assert!(close(gradient.at(-3.0), [0.0, 0.0, 0.0]));
        assert!(close(gradient.at(9.0), [1.0, 1.0, 0.0]));
    }

    #[test]
    fn drawing_outside_the_picture_is_ignored() {
        let mut canvas = Canvas::new(2, 2);
        canvas.add(-1, 0, [1.0; 3]);
        canvas.add(2, 0, [1.0; 3]);
        canvas.add(0, 2, [1.0; 3]);
        canvas.splat(-5.0, 7.5, [1.0; 3]);
        canvas.splat(-1.0, 0.0, [1.0; 3]);
        canvas.splat(0.5, 2.0, [1.0; 3]);
        canvas.splat(f32::NAN, 0.0, [1.0; 3]);
        canvas.splat(1e30, f32::NEG_INFINITY, [1.0; 3]);
        assert!(canvas.pixels().iter().all(|&pixel| pixel == BLACK));
        // Just outside, the pixels at the edge still get their share.
        canvas.splat(-0.5, 0.0, [1.0; 3]);
        assert_eq!(canvas.pixels()[0], [0.5; 3]);
    }

    #[test]
    fn light_between_pixels_is_shared_and_none_is_lost() {
        let mut canvas = Canvas::new(3, 3);
        canvas.splat(0.25, 1.5, [1.0, 0.0, 0.0]);
        let red: Vec<f32> = canvas.pixels().iter().map(|pixel| pixel[0]).collect();
        assert_eq!(red, [0.0, 0.0, 0.0, 0.375, 0.125, 0.0, 0.375, 0.125, 0.0]);
    }

    #[test]
    fn a_line_lays_down_light_in_step_with_its_length() {
        let mut canvas = Canvas::new(12, 3);
        canvas.line((1.0, 1.0), (9.0, 1.0), [1.0, 0.0, 0.0]);
        let total: f32 = canvas.pixels().iter().map(|pixel| pixel[0]).sum();
        assert!(
            (total - 8.0).abs() < 1e-4,
            "eight pixels of line hold {total}"
        );
        // Away from its ends the line is evenly lit, and it stays on its own row.
        assert!((canvas.pixels()[12 + 5][0] - 1.0).abs() < 1e-4);
        assert_eq!(canvas.pixels()[5], BLACK);
    }

    #[test]
    fn a_point_is_sampled_from_the_pixels_around_it() {
        let mut canvas = Canvas::new(2, 2);
        canvas.add(0, 0, [1.0, 0.0, 0.0]);
        canvas.add(1, 0, [0.0, 1.0, 0.0]);
        assert!(close(canvas.sample(0.0, 0.0), [1.0, 0.0, 0.0]));
        assert!(close(canvas.sample(0.5, 0.0), [0.5, 0.5, 0.0]));
        assert!(close(canvas.sample(0.5, 0.5), [0.25, 0.25, 0.0]));
        // Half way off the edge, half is black.
        assert!(close(canvas.sample(-0.5, 0.0), [0.5, 0.0, 0.0]));
        assert!(close(canvas.sample(-7.0, 0.0), BLACK));
    }

    #[test]
    fn whole_numbers_are_found_below_zero_too() {
        for (x, below) in [
            (0.0, 0),
            (0.99, 0),
            (1.0, 1),
            (7.5, 7),
            (-0.25, -1),
            (-1.0, -1),
            (-1.5, -2),
            (-7.0, -7),
            (123456.7, 123456),
        ] {
            assert_eq!(floor(x), below, "{x}");
            assert_eq!(floor(x), x.floor() as isize, "{x}");
        }
    }

    #[test]
    fn sampling_outside_the_picture_gives_black() {
        let mut canvas = Canvas::new(3, 2);
        canvas.pixels_mut().fill([1.0; 3]);
        // A pixel or more outside, however far, and at what is no place at all.
        for (x, y) in [
            (-1.0, 0.5),
            (3.0, 0.5),
            (1.0, -1.5),
            (1.0, 2.0),
            (1e30, 1.0),
            (-1e30, -1e30),
            (f32::INFINITY, 0.0),
            (0.0, f32::NEG_INFINITY),
            (f32::NAN, 1.0),
            (1.0, f32::NAN),
        ] {
            assert_eq!(canvas.sample(x, y), BLACK, "at {x}, {y}");
        }
        // Inside, and right up to the last pixel, it is the picture.
        assert!(close(canvas.sample(1.5, 0.5), [1.0; 3]));
        assert!(close(canvas.sample(2.0, 1.0), [1.0; 3]));
        assert!(close(canvas.sample(0.0, 0.0), [1.0; 3]));
        // Half a pixel past an edge, half is black. Past two edges, three quarters.
        assert!(close(canvas.sample(2.5, 1.0), [0.5; 3]));
        assert!(close(canvas.sample(2.0, 1.5), [0.5; 3]));
        assert!(close(canvas.sample(-0.5, 0.0), [0.5; 3]));
        assert!(close(canvas.sample(-0.5, -0.5), [0.25; 3]));
        assert!(close(canvas.sample(2.5, 1.5), [0.25; 3]));
    }

    #[test]
    fn the_picture_is_written_as_bytes_with_the_excess_cut_off() {
        let mut canvas = Canvas::new(2, 1);
        canvas.add(0, 0, [0.25, 2.0, -1.0]);
        let mut bytes = [0u8; 8];
        canvas.write_rgba(&mut bytes);
        assert_eq!(bytes, [64, 255, 0, 255, 0, 0, 0, 255]);
    }
}
