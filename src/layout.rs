//! Where the picture goes on the cell grid, and how many sub-pixels it gets.

/// Placement of a picture: size in sub-pixels, top-left corner in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub x: u32,
    pub y: u32,
}

impl Layout {
    /// Largest centred picture of the given aspect ratio that fits the terminal.
    ///
    /// `cells` is the terminal size as (columns, rows), `cell_px` the size of one cell in screen
    /// pixels as (width, height), `subpixels` the blitter's sub-pixels per cell as (columns,
    /// rows), and `aspect` the picture's width over height. The picture covers whole cells.
    /// Sub-pixels are not square in general, so `width / height` differs from `aspect`; the
    /// source is stretched to this size and looks right on screen.
    pub fn fit(cells: (u32, u32), cell_px: (u32, u32), subpixels: (u32, u32), aspect: f64) -> Self {
        let (cols, rows) = (cells.0.max(1), cells.1.max(1));
        let (cell_w, cell_h) = (f64::from(cell_px.0), f64::from(cell_px.1));
        let (avail_w, avail_h) = (f64::from(cols) * cell_w, f64::from(rows) * cell_h);

        let (shown_w, shown_h) = if avail_w / avail_h > aspect {
            (avail_h * aspect, avail_h)
        } else {
            (avail_w, avail_w / aspect)
        };
        let used_cols = ((shown_w / cell_w).round() as u32).clamp(1, cols);
        let used_rows = ((shown_h / cell_h).round() as u32).clamp(1, rows);

        Self {
            width: used_cols * subpixels.0,
            height: used_rows * subpixels.1,
            x: (cols - used_cols) / 2,
            y: (rows - used_rows) / 2,
        }
    }

    /// Size of one RGBA frame in bytes.
    pub fn frame_bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDESCREEN: f64 = 16.0 / 9.0;
    const SEXTANT: (u32, u32) = (2, 3);

    #[test]
    fn wide_terminal_uses_every_row_and_centres_horizontally() {
        // 190x50 cells of 10x20 px is 1900x1000 px: wider than 16:9.
        let layout = Layout::fit((190, 50), (10, 20), SEXTANT, WIDESCREEN);
        assert_eq!(
            layout,
            Layout {
                width: 178 * 2,
                height: 50 * 3,
                x: 6,
                y: 0
            }
        );
    }

    #[test]
    fn tall_terminal_uses_every_column_and_centres_vertically() {
        // 80x60 cells of 10x20 px is 800x1200 px: 16:9 needs 800x450 px, 22.5 rows.
        let layout = Layout::fit((80, 60), (10, 20), SEXTANT, WIDESCREEN);
        assert_eq!(layout.width, 80 * 2);
        assert_eq!(layout.x, 0);
        assert!(
            layout.height == 22 * 3 || layout.height == 23 * 3,
            "height {}",
            layout.height
        );
        assert_eq!(layout.y, (60 - layout.height / 3) / 2);
    }

    #[test]
    fn picture_covers_whole_cells_for_every_blitter() {
        for subpixels in [(1, 2), (2, 2), (2, 3), (2, 4)] {
            let layout = Layout::fit((123, 37), (9, 19), subpixels, WIDESCREEN);
            assert_eq!(layout.width % subpixels.0, 0);
            assert_eq!(layout.height % subpixels.1, 0);
            assert!(layout.x + layout.width / subpixels.0 <= 123);
            assert!(layout.y + layout.height / subpixels.1 <= 37);
        }
    }

    #[test]
    fn on_screen_aspect_matches_the_source() {
        let (cell_w, cell_h) = (10, 21);
        let layout = Layout::fit((200, 60), (cell_w, cell_h), SEXTANT, WIDESCREEN);
        let on_screen =
            f64::from(layout.width / 2 * cell_w) / f64::from(layout.height / 3 * cell_h);
        assert!(
            (on_screen - WIDESCREEN).abs() < 0.03,
            "on-screen aspect {on_screen}"
        );
    }

    #[test]
    fn degenerate_terminal_still_gets_one_cell() {
        let layout = Layout::fit((1, 1), (10, 20), SEXTANT, WIDESCREEN);
        assert_eq!(
            layout,
            Layout {
                width: 2,
                height: 3,
                x: 0,
                y: 0
            }
        );
        assert_eq!(layout.frame_bytes(), 2 * 3 * 4);
    }
}
