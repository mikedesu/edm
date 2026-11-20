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
        let (left, top) = (x.floor(), y.floor());
        let (right_share, bottom_share) = (x - left, y - top);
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
        let (left, top) = (x.floor(), y.floor());
        let (right_share, bottom_share) = (x - left, y - top);
        let at = |x: f32, y: f32| {
            let inside = x >= 0.0 && y >= 0.0 && x < self.width as f32 && y < self.height as f32;
            if inside {
                self.pixels[y as usize * self.width + x as usize]
            } else {
                BLACK
            }
        };
        let upper = mix(at(left, top), at(left + 1.0, top), right_share);
        let lower = mix(at(left, top + 1.0), at(left + 1.0, top + 1.0), right_share);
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
        assert!(canvas.pixels().iter().all(|&pixel| pixel == BLACK));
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
    fn the_picture_is_written_as_bytes_with_the_excess_cut_off() {
        let mut canvas = Canvas::new(2, 1);
        canvas.add(0, 0, [0.25, 2.0, -1.0]);
        let mut bytes = [0u8; 8];
        canvas.write_rgba(&mut bytes);
        assert_eq!(bytes, [64, 255, 0, 255, 0, 0, 0, 255]);
    }
}
