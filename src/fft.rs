//! Fast Fourier transform, for sizes that are powers of two.

/// A transform of one size, with its tables worked out in advance.
pub struct Fft {
    /// Where each input goes before the passes: its index with the bits reversed.
    order: Vec<usize>,
    /// `cos(2πk/size)` and `sin(2πk/size)` for every `k` below half the size.
    cos: Vec<f32>,
    sin: Vec<f32>,
}

impl Fft {
    pub fn new(size: usize) -> Self {
        assert!(
            size.is_power_of_two() && size >= 2,
            "a transform of {size} points is not supported"
        );
        let bits = size.trailing_zeros();
        let angle = |k: usize| std::f64::consts::TAU * k as f64 / size as f64;
        Self {
            order: (0..size)
                .map(|index| index.reverse_bits() >> (usize::BITS - bits))
                .collect(),
            cos: (0..size / 2).map(|k| angle(k).cos() as f32).collect(),
            sin: (0..size / 2).map(|k| angle(k).sin() as f32).collect(),
        }
    }

    pub fn size(&self) -> usize {
        self.order.len()
    }

    /// Replace the signal held in `re` and `im`, its real and imaginary parts, with its
    /// spectrum. Nothing is scaled: a sine of amplitude 1 that fits the size a whole number of
    /// times comes out as two bins of magnitude `size / 2`.
    pub fn forward(&self, re: &mut [f32], im: &mut [f32]) {
        let size = self.size();
        assert!(
            re.len() == size && im.len() == size,
            "the signal does not match the transform"
        );
        for (index, &target) in self.order.iter().enumerate() {
            if index < target {
                re.swap(index, target);
                im.swap(index, target);
            }
        }
        let mut span = 2;
        while span <= size {
            let half = span / 2;
            let stride = size / span;
            for start in (0..size).step_by(span) {
                for k in 0..half {
                    let (cos, sin) = (self.cos[k * stride], self.sin[k * stride]);
                    let (upper, lower) = (start + k, start + k + half);
                    // The lower point, turned by the angle of this step.
                    let turned_re = re[lower] * cos + im[lower] * sin;
                    let turned_im = im[lower] * cos - re[lower] * sin;
                    re[lower] = re[upper] - turned_re;
                    im[lower] = im[upper] - turned_im;
                    re[upper] += turned_re;
                    im[upper] += turned_im;
                }
            }
            span *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The transform by its definition, slow and plainly right.
    fn by_definition(re: &[f32], im: &[f32]) -> (Vec<f64>, Vec<f64>) {
        let size = re.len();
        (0..size)
            .map(|k| {
                let mut sum = (0.0, 0.0);
                for n in 0..size {
                    let angle = -std::f64::consts::TAU * (k * n % size) as f64 / size as f64;
                    let (x, y) = (f64::from(re[n]), f64::from(im[n]));
                    sum.0 += x * angle.cos() - y * angle.sin();
                    sum.1 += x * angle.sin() + y * angle.cos();
                }
                sum
            })
            .unzip()
    }

    /// Numbers that look random and are the same on every run.
    fn noise(count: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..count)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1 << 23) as f32 - 1.0
            })
            .collect()
    }

    #[test]
    fn matches_the_definition_at_every_size() {
        for size in [2, 4, 8, 64, 512] {
            let (mut re, mut im) = (noise(size, 1), noise(size, 2));
            let (want_re, want_im) = by_definition(&re, &im);
            Fft::new(size).forward(&mut re, &mut im);
            for k in 0..size {
                let error = (f64::from(re[k]) - want_re[k]).hypot(f64::from(im[k]) - want_im[k]);
                assert!(error < 1e-3, "size {size}, bin {k}: off by {error}");
            }
        }
    }

    #[test]
    fn a_sine_lands_in_its_own_bin_and_the_mirror_of_it() {
        let size = 1024;
        let mut re: Vec<f32> = (0..size)
            .map(|n| (std::f32::consts::TAU * 37.0 * n as f32 / size as f32).sin())
            .collect();
        let mut im = vec![0.0; size];
        Fft::new(size).forward(&mut re, &mut im);
        for k in 0..size {
            let magnitude = re[k].hypot(im[k]);
            let expected = if k == 37 || k == size - 37 {
                512.0
            } else {
                0.0
            };
            assert!(
                (magnitude - expected).abs() < 0.05,
                "bin {k} has magnitude {magnitude}"
            );
        }
    }

    #[test]
    fn a_constant_is_all_in_bin_zero() {
        let (mut re, mut im) = (vec![0.5; 16], vec![0.0; 16]);
        Fft::new(16).forward(&mut re, &mut im);
        assert!((re[0] - 8.0).abs() < 1e-6);
        assert!(re[1..].iter().chain(&im).all(|value| value.abs() < 1e-6));
    }

    #[test]
    #[should_panic(expected = "not supported")]
    fn sizes_that_are_not_powers_of_two_are_refused() {
        Fft::new(1000);
    }
}
