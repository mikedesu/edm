//! The playlist: the files to play, in the order they play in, and which of them is playing.
//!
//! Nothing here knows of sound or of the terminal.

use std::path::{Path, PathBuf};

/// Lines kept in view above and below the cursor of a list while there are more that way,
/// so that what comes next can be seen before the cursor gets there.
const MARGIN: usize = 2;

/// The files to play. A file can be in it more than once.
#[derive(Debug, Default)]
pub struct Playlist {
    tracks: Vec<PathBuf>,
    /// Which file is playing, as its place in `tracks`.
    playing: Option<usize>,
}

impl Playlist {
    pub fn new(tracks: Vec<PathBuf>) -> Self {
        Self {
            tracks,
            playing: None,
        }
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn tracks(&self) -> &[PathBuf] {
        &self.tracks
    }

    pub fn get(&self, index: usize) -> Option<&Path> {
        self.tracks.get(index).map(PathBuf::as_path)
    }

    /// Put `files` at the end of the list. Returns the place of the first of them.
    pub fn add(&mut self, files: Vec<PathBuf>) -> usize {
        let first = self.tracks.len();
        self.tracks.extend(files);
        first
    }

    /// The place in the list of the file that is playing, if one is.
    pub fn playing(&self) -> Option<usize> {
        self.playing
    }

    /// Note which file is playing. A place past the end of the list is taken as none.
    pub fn set_playing(&mut self, playing: Option<usize>) {
        self.playing = playing.filter(|&index| index < self.tracks.len());
    }
}

/// A place in a list that may be too long to show whole: the line the cursor is on, and the
/// first line on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scroll {
    pub cursor: usize,
    pub top: usize,
}

impl Scroll {
    /// Move the cursor `by` lines, stopping at the ends of a list of `len` lines.
    pub fn step(&mut self, by: isize, len: usize) {
        self.cursor = self
            .cursor
            .saturating_add_signed(by)
            .min(len.saturating_sub(1));
    }

    /// Bring the cursor back inside a list of `len` lines, and move the part on screen,
    /// `height` lines of it, as little as it takes to show the cursor with some lines
    /// around it.
    pub fn settle(&mut self, len: usize, height: usize) {
        self.cursor = self.cursor.min(len.saturating_sub(1));
        if height == 0 {
            // Nothing is on screen. The cursor's line is where to start once something is.
            self.top = self.cursor;
            return;
        }
        // A screen of a line or two has no room for lines around the cursor.
        let margin = MARGIN.min((height - 1) / 2);
        if self.cursor < self.top + margin {
            self.top = self.cursor.saturating_sub(margin);
        } else if self.cursor + margin >= self.top + height {
            self.top = self.cursor + margin + 1 - height;
        }
        // No empty lines under the list while there are lines above the screen to show.
        self.top = self.top.min(len.saturating_sub(height));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(count: usize) -> Playlist {
        Playlist::new(
            (0..count)
                .map(|n| PathBuf::from(format!("/m/{n}.mp3")))
                .collect(),
        )
    }

    #[test]
    fn a_new_playlist_plays_nothing() {
        let playlist = list(3);
        assert_eq!(playlist.len(), 3);
        assert_eq!(playlist.playing(), None);
        assert_eq!(playlist.get(2), Some(Path::new("/m/2.mp3")));
        assert_eq!(playlist.get(3), None);
        assert_eq!(Playlist::default().len(), 0);
    }

    #[test]
    fn only_a_file_in_the_list_can_be_the_one_playing() {
        let mut playlist = list(3);
        playlist.set_playing(Some(2));
        assert_eq!(playlist.playing(), Some(2));
        playlist.set_playing(Some(3));
        assert_eq!(playlist.playing(), None);
        playlist.set_playing(Some(0));
        playlist.set_playing(None);
        assert_eq!(playlist.playing(), None);
    }

    #[test]
    fn files_are_added_at_the_end_and_what_plays_goes_on() {
        let mut playlist = list(2);
        playlist.set_playing(Some(1));
        let first = playlist.add(vec!["/n/a.ogg".into(), "/m/0.mp3".into()]);
        assert_eq!(first, 2);
        assert_eq!(playlist.len(), 4);
        assert_eq!(playlist.playing(), Some(1));
        assert_eq!(playlist.get(2), Some(Path::new("/n/a.ogg")));
        // A file can be in the list twice.
        assert_eq!(playlist.get(3), playlist.get(0));
        assert_eq!(playlist.add(Vec::new()), 4);
    }

    #[test]
    fn the_cursor_stops_at_the_ends_of_the_list() {
        let mut scroll = Scroll::default();
        scroll.step(-1, 10);
        assert_eq!(scroll.cursor, 0);
        scroll.step(4, 10);
        assert_eq!(scroll.cursor, 4);
        scroll.step(100, 10);
        assert_eq!(scroll.cursor, 9);
        scroll.step(isize::MIN, 10);
        assert_eq!(scroll.cursor, 0);
        // An empty list has nowhere to go.
        scroll.step(1, 0);
        assert_eq!(scroll.cursor, 0);
    }

    #[test]
    fn the_screen_follows_the_cursor_with_lines_to_spare() {
        // Twenty lines on a screen of ten: nothing moves until the cursor nears the bottom.
        let mut scroll = Scroll { cursor: 7, top: 0 };
        scroll.settle(20, 10);
        assert_eq!(scroll.top, 0);
        scroll.cursor = 8;
        scroll.settle(20, 10);
        assert_eq!(scroll.top, 1, "two lines stay in view under the cursor");
        // At the end of the list there is nothing more to keep in view.
        scroll.cursor = 19;
        scroll.settle(20, 10);
        assert_eq!(scroll.top, 10);
        // And back up.
        scroll.cursor = 11;
        scroll.settle(20, 10);
        assert_eq!(scroll.top, 9);
        scroll.cursor = 0;
        scroll.settle(20, 10);
        assert_eq!(scroll.top, 0);
    }

    #[test]
    fn the_cursor_is_on_screen_whatever_the_sizes() {
        for len in 0..12 {
            for height in 0..12 {
                for start in 0..14 {
                    for cursor in 0..14 {
                        let mut scroll = Scroll { cursor, top: start };
                        scroll.settle(len, height);
                        let what = format!("len {len} height {height} from {start}/{cursor}");
                        assert!(scroll.cursor < len.max(1), "{what}: {scroll:?}");
                        assert!(scroll.top <= scroll.cursor, "{what}: {scroll:?}");
                        if height > 0 {
                            assert!(scroll.cursor < scroll.top + height, "{what}: {scroll:?}");
                            assert!(
                                scroll.top + height <= len.max(height),
                                "{what}: empty lines under the list, {scroll:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_list_that_shrinks_takes_the_cursor_with_it() {
        let mut scroll = Scroll {
            cursor: 30,
            top: 25,
        };
        scroll.settle(4, 10);
        assert_eq!(scroll, Scroll { cursor: 3, top: 0 });
        scroll.settle(0, 10);
        assert_eq!(scroll, Scroll { cursor: 0, top: 0 });
    }
}
