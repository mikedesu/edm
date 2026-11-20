//! Coloured smoke that rises from a row of vents along the bottom and curls as it goes. Each
//! vent is fed by a part of the spectrum, the low notes in the middle. Beats come out as
//! puffs, and stir the air.
//!
//! The air is worked out as a real fluid on a coarse grid, in the manner of Jos Stam's
//! "Stable Fluids": it carries itself along, and after every step it is corrected so that as
//! much air flows into each cell as out of it. That correction is what makes the smoke roll
//! up into mushrooms and whorls. The smoke itself is kept for every pixel of the picture, so
//! that the air can draw it out into threads finer than a cell.

use super::{Effect, Random, Scene, keep};
use crate::canvas::{BLACK, Canvas, Rgb, hsv, scale};

/// Pixels of the picture's height to one cell of the grid, and the fewest and the most rows
/// and columns of cells there may be. The air has no fine detail to lose, and the work grows
/// with the number of cells.
const CELL: f32 = 2.0;
const ROWS: (f32, f32) = (24.0, 96.0);
const COLUMNS: (f32, f32) = (8.0, 256.0);

/// Vents along the bottom. The middle one is fed by the lowest notes, and the ones either
/// side of it by higher and higher ones.
const VENTS: usize = 7;

/// How wide a vent is and how far up it reaches, as shares of the picture's width and
/// height.
const VENT_WIDTH: f32 = 0.02;
const VENT_DEPTH: f32 = 0.04;

/// How thick the smoke leaves a vent when there is no sound, as a share of how thick it is
/// at full level, and how much thicker a full beat makes it.
const WISP: f32 = 0.10;
const PUFF: f32 = 0.8;

/// How fast the air leaves a vent, in heights of the picture each second: with no sound,
/// what a band at full level adds, and how many times faster a full beat makes it.
const JET_REST: f32 = 0.10;
const JET: f32 = 0.45;
const JET_BEAT: f32 = 2.0;

/// How fast air is fed in all along the bottom, in heights of the picture each second. It
/// carries the smoke up and out at the top.
const DRAUGHT: f32 = 0.10;

/// How hard smoke pulls the air it is in upward: heights of the picture each second, gained
/// each second, by the thickest smoke.
const BUOYANCY: f32 = 1.4;

/// How strongly whorls in the air are wound back up. A coarse grid smooths them away, and
/// this gives back what it takes.
const WHORL: f32 = 5.0;

/// Seconds the smoke takes to thin out most of the way, and the air to lose most of its
/// speed.
const THINS: f32 = 3.5;
const SLOWS: f32 = 6.0;

/// A beat stirs the air: a whorl is set turning somewhere in it. How fast a full beat turns
/// it, in heights of the picture each second, and how big it is, as a share of that height.
const STIR: f32 = 0.25;
const STIR_SIZE: f32 = 0.16;

/// Rounds of working out the pressure in each step. It starts from the pressure of the step
/// before, which is close already. Each round moves a cell past what its neighbours call
/// for, by `OVERSHOOT` times the way there: measured on a busy sound, ten such rounds leave
/// less undone than twenty plain ones.
const ROUNDS: usize = 10;
const OVERSHOOT: f32 = 1.6;

/// The longest step in time the air is moved by at once, in seconds.
const LONGEST_STEP: f32 = 0.05;

/// The colours of the smoke: how far round the colour wheel one vent is from the next, how
/// many turns of the wheel they all drift each second, and how strong the colour is.
const HUE_STEP: f32 = 0.17;
const HUE_DRIFT: f32 = 0.012;
const SATURATION: f32 = 0.9;

/// How bright the smoke comes out: the brightness of smoke as thick as it leaves a vent at
/// full level is this over one more than this. Thin smoke shows in proportion to how thick
/// it is, so a high number brings out the thin threads.
const EXPOSURE: f32 = 4.0;

/// One number for every cell of the grid, row after row from the top.
type Field = Vec<f32>;

/// Where in the grid a pixel lies. The outermost cells are outside the picture.
fn cell_of(pixel: f32, pixels: usize, cells: usize) -> f32 {
    0.5 + (pixel + 0.5) / pixels as f32 * (cells - 2) as f32
}

/// Where in the picture the middle of a cell lies.
fn pixel_of(cell: f32, pixels: usize, cells: usize) -> f32 {
    (cell - 0.5) / (cells - 2) as f32 * pixels as f32 - 0.5
}

/// Where each pixel along one side of the picture lies in the grid: the cell before it, and
/// how far it is from there toward the next.
fn cells_of(pixels: usize, cells: usize) -> Vec<(usize, f32)> {
    (0..pixels)
        .map(|pixel| {
            let cell = cell_of(pixel as f32, pixels, cells);
            let before = (cell as usize).min(cells - 2);
            (before, cell - before as f32)
        })
        .collect()
}

pub struct Smoke {
    /// The size of the picture.
    width: usize,
    height: usize,
    /// Cells across and down. The outermost cells on every side lie outside the picture:
    /// they hold what the edges do to the air.
    columns: usize,
    rows: usize,
    /// How fast the air in each cell moves, in cells each second: to the right, and
    /// downward.
    across: Field,
    down: Field,
    /// How hard the air in each cell is pressed. It is kept from one step to the next as a
    /// first guess.
    pressure: Field,
    /// Room to work in.
    spare: [Field; 2],
    /// The smoke at every pixel of the picture, as the light it gives back, and the smoke one
    /// step earlier. There is a border of one pixel all round that stays clear: it is the
    /// air outside the picture.
    smoke: Vec<Rgb>,
    before: Vec<Rgb>,
    /// Where each column and each row of pixels lies in the grid.
    column_cells: Vec<(usize, f32)>,
    row_cells: Vec<(usize, f32)>,
    /// The hue of the middle vent.
    hue: f32,
    /// The count of beats when the last picture was drawn.
    beats: Option<u64>,
    random: Random,
}

impl Default for Smoke {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            columns: 0,
            rows: 0,
            across: Field::new(),
            down: Field::new(),
            pressure: Field::new(),
            spare: [Field::new(), Field::new()],
            smoke: Vec::new(),
            before: Vec::new(),
            column_cells: Vec::new(),
            row_cells: Vec::new(),
            hue: 0.0,
            beats: None,
            random: Random::new(),
        }
    }
}

impl Smoke {
    /// Lay out a grid for a picture of this size, with still, clear air.
    fn lay_out(&mut self, width: usize, height: usize, aspect: f32) {
        let rows = (height as f32 / CELL).round().clamp(ROWS.0, ROWS.1);
        // Cells are square on screen, so the grid has the shape of the picture.
        let shape = width as f32 * aspect / height as f32;
        let columns = (rows * shape).round().clamp(COLUMNS.0, COLUMNS.1);
        (self.width, self.height) = (width, height);
        (self.columns, self.rows) = (columns as usize + 2, rows as usize + 2);
        let cells = self.columns * self.rows;
        self.across = vec![0.0; cells];
        self.down = vec![0.0; cells];
        self.pressure = vec![0.0; cells];
        self.spare = [vec![0.0; cells], vec![0.0; cells]];
        self.smoke = vec![BLACK; (width + 2) * (height + 2)];
        self.before = self.smoke.clone();
        self.column_cells = cells_of(width, self.columns);
        self.row_cells = cells_of(height, self.rows);
    }

    /// Where the smoke of a pixel is kept.
    fn place(&self, x: usize, y: usize) -> usize {
        (y + 1) * (self.width + 2) + x + 1
    }

    /// How fast the air moves at a point that may lie between cells: to the right, and
    /// downward. Beyond the edge it is as at the edge.
    fn air_at(&self, x: f32, y: f32) -> (f32, f32) {
        let (columns, rows) = (self.columns, self.rows);
        let x = x.clamp(0.0, (columns - 1) as f32);
        let y = y.clamp(0.0, (rows - 1) as f32);
        let (left, top) = ((x as usize).min(columns - 2), (y as usize).min(rows - 2));
        self.air_between(left, x - left as f32, top, y - top as f32)
    }

    /// How fast the air moves at a point between four cells: `right_share` of the way from
    /// column `left` to the next, and `bottom_share` of the way from row `top` to the next.
    fn air_between(
        &self,
        left: usize,
        right_share: f32,
        top: usize,
        bottom_share: f32,
    ) -> (f32, f32) {
        let upper = top * self.columns + left;
        let lower = upper + self.columns;
        let blend = |field: &[f32]| {
            let above = field[upper] + (field[upper + 1] - field[upper]) * right_share;
            let below = field[lower] + (field[lower + 1] - field[lower]) * right_share;
            above + (below - above) * bottom_share
        };
        (blend(&self.across), blend(&self.down))
    }

    /// Fill the vents with smoke and blow it upward.
    fn feed(&mut self, levels: &[f32; VENTS], beat: f32) {
        let (columns, rows) = (self.columns, self.rows);
        let (width, height) = (self.width, self.height);
        let spread = (width as f32 * VENT_WIDTH).max(1.5);
        let depth = ((height as f32 * VENT_DEPTH).round() as usize).clamp(1, height);
        for (vent, &level) in levels.iter().enumerate() {
            let centre = (vent as f32 + 0.5) / VENTS as f32 * width as f32 - 0.5;
            let from_middle = vent.abs_diff(VENTS / 2);
            let colour = hsv(self.hue + from_middle as f32 * HUE_STEP, SATURATION, 1.0);
            let thick = (WISP + (1.0 - WISP) * level) * (1.0 + PUFF * beat);
            // The vent is thickest and fastest along its middle.
            let share = |x: f32| {
                let off = (x - centre) / spread;
                (-0.5 * off * off).exp()
            };

            let reach = (spread * 3.0).ceil();
            let across =
                (centre - reach).max(0.0) as usize..((centre + reach) as usize + 1).min(width);
            for y in height - depth..height {
                for x in across.clone() {
                    let full = scale(colour, thick * share(x as f32));
                    let place = self.place(x, y);
                    let pixel = &mut self.smoke[place];
                    *pixel = [0, 1, 2].map(|part| pixel[part].max(full[part]));
                }
            }

            let speed = (JET_REST + JET * level) * (1.0 + JET_BEAT * beat) * (rows - 2) as f32;
            let top = cell_of((height - depth) as f32, height, rows).round() as usize;
            for y in top.clamp(1, rows - 2)..rows - 1 {
                for x in 1..columns - 1 {
                    let share = share(pixel_of(x as f32, width, columns));
                    if share > 0.01 {
                        let cell = y * columns + x;
                        self.down[cell] += (-speed - self.down[cell]) * share;
                    }
                }
            }
        }
    }

    /// Set a whorl turning at a place picked at random.
    fn stir(&mut self, strength: f32) {
        let (columns, rows) = (self.columns, self.rows);
        let centre = (
            self.random.between(0.15, 0.85) * columns as f32,
            self.random.between(0.2, 0.8) * rows as f32,
        );
        let turn = if self.random.roll() < 0.5 { -1.0 } else { 1.0 };
        let size = (STIR_SIZE * rows as f32).max(1.0);
        let speed = turn * STIR * strength * rows as f32;
        let reach = (size * 2.5) as isize;
        for y in centre.1 as isize - reach..=centre.1 as isize + reach {
            for x in centre.0 as isize - reach..=centre.0 as isize + reach {
                if x < 1 || y < 1 || x >= columns as isize - 1 || y >= rows as isize - 1 {
                    continue;
                }
                let (off_x, off_y) = ((x as f32 - centre.0) / size, (y as f32 - centre.1) / size);
                // Fastest one `size` out from the middle, and still at the middle and far out.
                let share = (0.5 - 0.5 * (off_x * off_x + off_y * off_y)).exp();
                let cell = y as usize * columns + x as usize;
                self.across[cell] -= off_y * share * speed;
                self.down[cell] += off_x * share * speed;
            }
        }
    }

    /// What the edges do to the air: none passes the sides, a steady draught comes in at the
    /// bottom, and at the top it leaves as it likes.
    fn hold_edges(&mut self) {
        let (columns, rows) = (self.columns, self.rows);
        let draught = -DRAUGHT * (rows - 2) as f32;
        for y in 0..rows {
            let (left, right) = (y * columns, y * columns + columns - 1);
            self.across[left] = -self.across[left + 1];
            self.across[right] = -self.across[right - 1];
            self.down[left] = self.down[left + 1];
            self.down[right] = self.down[right - 1];
        }
        for x in 0..columns {
            let (top, bottom) = (x, (rows - 1) * columns + x);
            self.across[top] = self.across[top + columns];
            self.down[top] = self.down[top + columns];
            (self.across[bottom], self.down[bottom]) = (0.0, draught);
        }
    }

    /// Push the air about: smoke lifts it, and whorls are wound up.
    fn push(&mut self, dt: f32) {
        let (columns, rows) = (self.columns, self.rows);
        let (width, height) = (self.width, self.height);
        let lift = BUOYANCY * (rows - 2) as f32 * dt;
        let nearest = |cell: usize, pixels: usize, cells: usize| {
            (pixel_of(cell as f32, pixels, cells).round().max(0.0) as usize).min(pixels - 1)
        };
        for y in 1..rows - 1 {
            let pixel_y = nearest(y, height, rows);
            for x in 1..columns - 1 {
                let smoke = self.smoke[self.place(nearest(x, width, columns), pixel_y)];
                let thick = smoke[0].max(smoke[1]).max(smoke[2]);
                self.down[y * columns + x] -= lift * thick.min(1.5);
            }
        }

        // How fast the air turns about each cell.
        let turning = &mut self.spare[0];
        for y in 1..rows - 1 {
            for x in 1..columns - 1 {
                let cell = y * columns + x;
                turning[cell] = 0.5
                    * ((self.down[cell + 1] - self.down[cell - 1])
                        - (self.across[cell + columns] - self.across[cell - columns]));
            }
        }
        // Push each whorl along its own turning, toward where the turning is strongest.
        for y in 2..rows.saturating_sub(2) {
            for x in 2..columns.saturating_sub(2) {
                let cell = y * columns + x;
                let toward_x = 0.5 * (turning[cell + 1].abs() - turning[cell - 1].abs());
                let toward_y =
                    0.5 * (turning[cell + columns].abs() - turning[cell - columns].abs());
                let length = toward_x.hypot(toward_y) + 1e-5;
                let wind_up = WHORL * dt * turning[cell] / length;
                self.across[cell] += toward_y * wind_up;
                self.down[cell] -= toward_x * wind_up;
            }
        }
    }

    /// How much more air leaves a cell than enters it, in cells each second.
    fn surplus(&self, cell: usize) -> f32 {
        0.5 * (self.across[cell + 1] - self.across[cell - 1] + self.down[cell + self.columns]
            - self.down[cell - self.columns])
    }

    /// Correct the air so that as much flows into each cell as out of it.
    fn settle(&mut self) {
        let (columns, rows) = (self.columns, self.rows);
        self.hold_edges();
        for y in 1..rows - 1 {
            for x in 1..columns - 1 {
                let cell = y * columns + x;
                self.spare[0][cell] = self.surplus(cell);
            }
        }
        // The pressure that would push that surplus back. Each round brings every cell into
        // line with its four neighbours.
        let (surplus, pressure) = (&self.spare[0], &mut self.pressure);
        for _ in 0..ROUNDS {
            for y in 1..rows - 1 {
                for x in 1..columns - 1 {
                    let cell = y * columns + x;
                    let called_for = 0.25
                        * (pressure[cell - 1]
                            + pressure[cell + 1]
                            + pressure[cell - columns]
                            + pressure[cell + columns]
                            - surplus[cell]);
                    pressure[cell] += OVERSHOOT * (called_for - pressure[cell]);
                }
            }
            // Walls press back as hard as they are pressed. The open top does not press.
            for y in 0..rows {
                let (left, right) = (y * columns, y * columns + columns - 1);
                pressure[left] = pressure[left + 1];
                pressure[right] = pressure[right - 1];
            }
            for x in 0..columns {
                let bottom = (rows - 1) * columns + x;
                pressure[x] = 0.0;
                pressure[bottom] = pressure[bottom - columns];
            }
        }
        for y in 1..rows - 1 {
            for x in 1..columns - 1 {
                let cell = y * columns + x;
                self.across[cell] -= 0.5 * (pressure[cell + 1] - pressure[cell - 1]);
                self.down[cell] -= 0.5 * (pressure[cell + columns] - pressure[cell - columns]);
            }
        }
        self.hold_edges();
    }

    /// Move the air and the smoke on by `dt` seconds.
    fn step(&mut self, dt: f32) {
        let (columns, rows) = (self.columns, self.rows);
        let (width, height) = (self.width, self.height);
        self.push(dt);

        // The air carries itself along: each cell takes the speed of the air that arrives
        // in it. The spares take the new speeds while the old are read.
        let slowed = keep(dt, SLOWS);
        for y in 1..rows - 1 {
            for x in 1..columns - 1 {
                let cell = y * columns + x;
                let from = (
                    x as f32 - self.across[cell] * dt,
                    y as f32 - self.down[cell] * dt,
                );
                let (across, down) = self.air_at(from.0, from.1);
                self.spare[0][cell] = across * slowed;
                self.spare[1][cell] = down * slowed;
            }
        }
        std::mem::swap(&mut self.across, &mut self.spare[0]);
        std::mem::swap(&mut self.down, &mut self.spare[1]);
        self.settle();

        // And it carries the smoke, which thins as it goes. What comes in over an edge of
        // the picture is clear air, from the border.
        let thinned = keep(dt, THINS);
        let pixels_a_cell = (
            dt * width as f32 / (columns - 2) as f32,
            dt * height as f32 / (rows - 2) as f32,
        );
        let stride = width + 2;
        let furthest = (width as f32 + 0.999, height as f32 + 0.999);
        std::mem::swap(&mut self.smoke, &mut self.before);
        for y in 0..height {
            let (top, bottom_share) = self.row_cells[y];
            for x in 0..width {
                let (left, right_share) = self.column_cells[x];
                let (across, down) = self.air_between(left, right_share, top, bottom_share);
                let from_x = ((x + 1) as f32 - across * pixels_a_cell.0).clamp(0.0, furthest.0);
                let from_y = ((y + 1) as f32 - down * pixels_a_cell.1).clamp(0.0, furthest.1);
                // Neither is below zero, so cutting off the fraction rounds down.
                let (left, top) = (from_x as usize, from_y as usize);
                let (right_share, bottom_share) = (from_x - left as f32, from_y - top as f32);
                let place = top * stride + left;
                // Two pixels of one row, and the two under them.
                let around = &self.before[place..place + stride + 2];
                let (upper_left, upper_right) = (around[0], around[1]);
                let (lower_left, lower_right) = (around[stride], around[stride + 1]);
                self.smoke[(y + 1) * stride + x + 1] = [0, 1, 2].map(|part| {
                    let upper =
                        upper_left[part] + (upper_right[part] - upper_left[part]) * right_share;
                    let lower =
                        lower_left[part] + (lower_right[part] - lower_left[part]) * right_share;
                    (upper + (lower - upper) * bottom_share) * thinned
                });
            }
        }
    }

    /// The level of the part of the spectrum that feeds each vent.
    fn levels(bands: &[f32]) -> [f32; VENTS] {
        let parts = VENTS / 2 + 1;
        std::array::from_fn(|vent| {
            let part = vent.abs_diff(VENTS / 2);
            let (from, to) = (part * bands.len() / parts, (part + 1) * bands.len() / parts);
            let of_part = &bands[from..to];
            of_part.iter().sum::<f32>() / of_part.len().max(1) as f32
        })
    }
}

impl Effect for Smoke {
    fn name(&self) -> &'static str {
        "smoke"
    }

    fn draw(&mut self, canvas: &mut Canvas, scene: &Scene) {
        let (width, height) = (canvas.width(), canvas.height());
        if width == 0 || height == 0 {
            return;
        }
        if (self.width, self.height) != (width, height) {
            self.lay_out(width, height, scene.pixel_aspect);
        }
        let sound = scene.sound;
        let dt = scene.dt.min(LONGEST_STEP);

        let fresh = self.beats.is_some_and(|before| sound.beats > before);
        self.beats = Some(sound.beats);
        if fresh {
            self.stir(sound.beat);
        }
        self.feed(&Self::levels(&sound.bands), sound.beat);
        if dt > 0.0 {
            self.step(dt);
        }
        self.hue = (self.hue + dt * HUE_DRIFT).rem_euclid(1.0);

        // Thin smoke shows in proportion to how thick it is, and thick smoke never quite
        // reaches full brightness. All three parts of a colour are dimmed alike, so that
        // thick smoke keeps its colour rather than going white.
        for y in 0..height {
            let smoke = &self.smoke[self.place(0, y)..self.place(width, y)];
            let row = &mut canvas.pixels_mut()[y * width..(y + 1) * width];
            for (pixel, smoke) in row.iter_mut().zip(smoke) {
                let thick = smoke[0].max(smoke[1]).max(smoke[2]);
                *pixel = scale(*smoke, EXPOSURE / (1.0 + EXPOSURE * thick));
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

    fn blow(smoke: &mut Smoke, sound: &Analysis, frames: usize) -> Canvas {
        let mut canvas = Canvas::new(200, 100);
        for _ in 0..frames {
            smoke.draw(&mut canvas, &scene(sound, 1.0 / 60.0));
        }
        canvas
    }

    /// The light in a part of a picture.
    fn light(
        canvas: &Canvas,
        columns: std::ops::Range<usize>,
        rows: std::ops::Range<usize>,
    ) -> f32 {
        rows.flat_map(|y| columns.clone().map(move |x| (x, y)))
            .map(|(x, y)| canvas.pixels()[y * canvas.width() + x].iter().sum::<f32>())
            .sum()
    }

    #[test]
    fn the_smoke_rises_from_the_bottom() {
        let sound = steady(|_| 0.8);
        let mut smoke = Smoke::default();
        let early = blow(&mut smoke, &sound, 10);
        assert!(
            light(&early, 0..200, 85..100) > 50.0,
            "no smoke at the vents"
        );
        assert_eq!(
            light(&early, 0..200, 0..50),
            0.0,
            "smoke at the top at once"
        );
        let later = blow(&mut smoke, &sound, 240);
        let top = light(&later, 0..200, 0..50);
        assert!(top > 100.0, "after four seconds the top half holds {top}");
    }

    #[test]
    fn a_louder_part_of_the_spectrum_gives_more_smoke_at_its_vents() {
        let bands = busy_sound().bands.len();
        // The lowest quarter of the bands feeds the middle vent, the highest the outer two.
        let low = steady(|band| if band < bands / 4 { 0.9 } else { 0.0 });
        let mut smoke = Smoke::default();
        let canvas = blow(&mut smoke, &low, 120);
        let (middle, sides) = (
            light(&canvas, 80..120, 0..100),
            light(&canvas, 0..25, 0..100) + light(&canvas, 175..200, 0..100),
        );
        assert!(
            middle > 3.0 * sides,
            "{middle} in the middle, {sides} at the sides"
        );

        let high = steady(|band| if band >= bands * 3 / 4 { 0.9 } else { 0.0 });
        let mut smoke = Smoke::default();
        let canvas = blow(&mut smoke, &high, 120);
        let (middle, sides) = (
            light(&canvas, 80..120, 0..100),
            light(&canvas, 0..25, 0..100) + light(&canvas, 175..200, 0..100),
        );
        assert!(
            sides > 3.0 * middle,
            "{middle} in the middle, {sides} at the sides"
        );
    }

    #[test]
    fn each_vent_has_a_colour_of_its_own_and_the_two_sides_match() {
        let mut smoke = Smoke::default();
        let canvas = blow(&mut smoke, &steady(|_| 0.9), 2);
        // The bottom row, at the middle of each vent.
        let at_vent = |vent: usize| canvas.pixels()[99 * 200 + (vent * 200 + 100) / VENTS];
        // The same colour but for its brightness: the parts are in the same proportion.
        let alike = |colour: Rgb, like: Rgb| {
            let most = |colour: Rgb| colour.iter().fold(0.0f32, |most, &part| most.max(part));
            (0..3).all(|part| (colour[part] / most(colour) - like[part] / most(like)).abs() < 0.1)
        };
        assert!(alike(at_vent(2), at_vent(4)));
        assert!(alike(at_vent(0), at_vent(6)));
        for vent in 0..3 {
            assert!(
                !alike(at_vent(vent), at_vent(vent + 1)),
                "vents {vent} and {} look alike",
                vent + 1
            );
        }
        // The middle vent starts out red, and thick smoke keeps its colour.
        let middle = at_vent(3);
        assert!(alike(middle, hsv(0.0, SATURATION, 1.0)), "{middle:?}");
    }

    #[test]
    fn the_air_is_corrected_so_that_little_more_leaves_a_cell_than_enters_it() {
        let mut smoke = Smoke::default();
        smoke.lay_out(200, 100, 0.75);
        let (columns, rows) = (smoke.columns, smoke.rows);
        // Let the draught from the bottom fill the grid first: it takes many steps.
        for _ in 0..400 {
            smoke.settle();
        }
        let still = smoke.across.clone();
        let surplus = |smoke: &Smoke| -> f32 {
            let cells = (2..rows - 2).flat_map(|y| (2..columns - 2).map(move |x| y * columns + x));
            cells.map(|cell| smoke.surplus(cell).abs()).sum()
        };
        let at_rest = surplus(&smoke);

        // Air blown outward from one point and drawn inward to another.
        let middle = rows as f32 / 2.0;
        let blow = |smoke: &mut Smoke, centre: f32, outward: f32, round: f32| {
            for y in 1..rows - 1 {
                for x in 1..columns - 1 {
                    let (off_x, off_y) = (x as f32 - centre, y as f32 - middle);
                    let share = (-(off_x * off_x + off_y * off_y) / 60.0).exp();
                    smoke.across[y * columns + x] += (off_x * outward - off_y * round) * share;
                    smoke.down[y * columns + x] += (off_y * outward + off_x * round) * share;
                }
            }
        };
        let (left, right) = (columns as f32 * 0.35, columns as f32 * 0.65);
        blow(&mut smoke, left, 1.0, 0.0);
        blow(&mut smoke, right, -1.0, 0.0);
        let before = surplus(&smoke);
        // One go takes a good part of it away. The rest is spread wide, and goes over the next few
        // pictures, each starting from the pressure of the last.
        smoke.settle();
        let after_one = surplus(&smoke);
        for _ in 0..20 {
            smoke.settle();
        }
        let after = surplus(&smoke);
        assert!(
            after_one < 0.6 * before,
            "{before} before, {after_one} after one go"
        );
        assert!(
            before > 20.0 * at_rest,
            "nothing to correct: {before} against {at_rest} at rest"
        );
        assert!(
            after < 0.1 * before,
            "{before} before, {after} after, {at_rest} at rest"
        );

        // Air that goes round a point needs no correcting, and is left as it was.
        let gap = |smoke: &Smoke, like: &[f32]| -> f32 {
            (smoke.across.iter().zip(like))
                .map(|(now, like)| (now - like).abs())
                .sum()
        };
        let mut smoke = Smoke::default();
        smoke.lay_out(200, 100, 0.75);
        for _ in 0..400 {
            smoke.settle();
        }
        blow(&mut smoke, left, 0.0, 1.0);
        let (turning, size) = (smoke.across.clone(), gap(&smoke, &still));
        smoke.settle();
        let changed = gap(&smoke, &turning);
        assert!(size > 100.0, "no whorl: {size}");
        assert!(
            changed < 0.05 * size,
            "a whorl of {size} changed by {changed}"
        );
    }

    #[test]
    fn a_beat_stirs_the_air() {
        let turning = |beats: bool| {
            let mut sound = steady(|_| 0.3);
            let mut smoke = Smoke::default();
            for frame in 0..60 {
                if beats && frame % 15 == 0 {
                    (sound.beat, sound.beats) = (1.0, sound.beats + 1);
                } else {
                    sound.beat *= 0.8;
                }
                smoke.draw(&mut Canvas::new(200, 100), &scene(&sound, 1.0 / 60.0));
            }
            let (columns, rows) = (smoke.columns, smoke.rows);
            let mut total = 0.0;
            for y in 1..rows - 1 {
                for x in 1..columns - 1 {
                    let cell = y * columns + x;
                    total += ((smoke.down[cell + 1] - smoke.down[cell - 1])
                        - (smoke.across[cell + columns] - smoke.across[cell - columns]))
                        .abs();
                }
            }
            total
        };
        let (calm, stirred) = (turning(false), turning(true));
        assert!(stirred > 1.5 * calm, "{stirred} with beats, {calm} without");
    }

    #[test]
    fn the_smoke_thins_out_when_the_sound_stops() {
        let mut smoke = Smoke::default();
        let loud = blow(&mut smoke, &steady(|_| 0.9), 180);
        let quiet = blow(&mut smoke, &steady(|_| 0.0), 600);
        let (before, after) = (light(&loud, 0..200, 0..100), light(&quiet, 0..200, 0..100));
        assert!(
            after < 0.5 * before,
            "{before} while loud, {after} ten seconds on"
        );
        assert!(after > 0.0, "not a wisp is left");
    }

    #[test]
    fn smoke_that_leaves_the_picture_does_not_come_back() {
        let mut smoke = Smoke::default();
        blow(&mut smoke, &steady(|_| 0.9), 300);
        // The border of clear air all round the picture is still clear.
        let stride = smoke.width + 2;
        for (place, pixel) in smoke.smoke.iter().enumerate() {
            let (x, y) = (place % stride, place / stride);
            if x == 0 || y == 0 || x == stride - 1 || y == smoke.height + 1 {
                assert_eq!(*pixel, BLACK, "smoke in the border at {x}, {y}");
            }
        }
    }

    #[test]
    fn the_grid_keeps_the_shape_of_the_picture() {
        let mut smoke = Smoke::default();
        smoke.lay_out(380, 150, 0.75);
        assert_eq!((smoke.columns, smoke.rows), (143 + 2, 75 + 2));
        // A small picture gets no fewer rows than the least, and a huge one no more cells
        // than the most.
        smoke.lay_out(40, 20, 0.5);
        assert_eq!((smoke.columns, smoke.rows), (24 + 2, 24 + 2));
        smoke.lay_out(4000, 1000, 1.0);
        assert_eq!((smoke.columns, smoke.rows), (256 + 2, 96 + 2));
        // The two ways between pixels and cells undo each other.
        let cell = cell_of(37.0, 380, 145);
        assert!((pixel_of(cell, 380, 145) - 37.0).abs() < 1e-3);
        // Every pixel lies between two cells of the grid.
        smoke.lay_out(380, 150, 0.75);
        assert!(
            smoke
                .column_cells
                .iter()
                .all(|&(cell, share)| cell + 1 < 145 && (0.0..=1.0).contains(&share))
        );
        assert_eq!(smoke.column_cells.len(), 380);
        assert_eq!(smoke.row_cells.len(), 150);
    }
}
