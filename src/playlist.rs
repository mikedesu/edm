//! The playlist: the files to play, in the order they play in, and which of them is playing.
//!
//! Nothing here knows of sound or of the terminal.

use std::path::{Path, PathBuf};

use crate::library::Saved;

/// Lines kept in view above and below the cursor of a list while there are more that way,
/// so that what comes next can be seen before the cursor gets there.
const MARGIN: usize = 2;

/// The files to play. A file can be in it more than once.
#[derive(Debug, Default)]
pub struct Playlist {
    tracks: Vec<PathBuf>,
    /// Which file is playing, as its place in `tracks`.
    playing: Option<usize>,
    /// The name it goes by and the file that holds it, once it has been saved or if it was
    /// opened from a file. Until then it has no name and is kept nowhere.
    saved: Option<Saved>,
    /// It is no longer what its file holds: files have been added, removed or moved since
    /// it was read or written.
    changed: bool,
}

impl Playlist {
    /// A playlist of `tracks`, which was read from the file in `saved` if there is one.
    pub fn new(tracks: Vec<PathBuf>, saved: Option<Saved>) -> Self {
        Self {
            tracks,
            playing: None,
            saved,
            changed: false,
        }
    }

    /// The name it goes by and the file that holds it, if it has them.
    pub fn saved(&self) -> Option<&Saved> {
        self.saved.as_ref()
    }

    /// Whether it has been changed since it was read or written.
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// Note that it has just been written to the file in `saved`, under the name there.
    pub fn set_saved(&mut self, saved: Saved) {
        self.saved = Some(saved);
        self.changed = false;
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
        self.changed |= !files.is_empty();
        self.tracks.extend(files);
        first
    }

    /// Take the file at place `index` out of the list, and return it. If it was the one
    /// playing, no file of the list is playing after this: what comes of the sound is for
    /// the caller to say.
    pub fn remove(&mut self, index: usize) -> Option<PathBuf> {
        if index >= self.tracks.len() {
            return None;
        }
        self.playing = match self.playing {
            Some(playing) if playing == index => None,
            Some(playing) if playing > index => Some(playing - 1),
            playing => playing,
        };
        self.changed = true;
        Some(self.tracks.remove(index))
    }

    /// Move the file at place `index` one place down the list, or up it. Returns its new
    /// place, or `None` if it is at the end of the list that way already. The file that is
    /// playing goes on being the one playing, wherever it ends up.
    pub fn shift(&mut self, index: usize, down: bool) -> Option<usize> {
        let to = if down {
            index.checked_add(1).filter(|&to| to < self.tracks.len())?
        } else {
            index.checked_sub(1).filter(|_| index < self.tracks.len())?
        };
        self.tracks.swap(index, to);
        self.changed = true;
        self.playing = match self.playing {
            Some(playing) if playing == index => Some(to),
            Some(playing) if playing == to => Some(index),
            playing => playing,
        };
        Some(to)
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

/// The words of a filter as it was typed, ready for [`matches()`]: in small letters.
pub fn filter_words(typed: &str) -> Vec<String> {
    typed.split_whitespace().map(str::to_lowercase).collect()
}

/// Whether a file passes a filter: every word of the filter has to be somewhere in its
/// title or its path, in capitals or not. The path counts so that the name of an album's
/// folder finds its songs, and no words at all are a filter that everything passes.
pub fn matches(words: &[String], title: &str, path: &Path) -> bool {
    if words.is_empty() {
        return true;
    }
    let text = format!("{title}\n{}", path.to_string_lossy()).to_lowercase();
    words.iter().all(|word| text.contains(word.as_str()))
}

/// A place in a list that may be too long to show whole: the line the cursor is on, and the
/// first line on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scroll {
    pub cursor: usize,
    pub top: usize,
}

impl Scroll {
    /// How many lines are kept in sight above and below the cursor where `height` lines of
    /// a list are on screen. A screen of a line or two has no room for any.
    pub fn margin(height: usize) -> usize {
        MARGIN.min(height.saturating_sub(1) / 2)
    }

    /// Move the cursor `by` lines, stopping at the ends of a list of `len` lines.
    pub fn step(&mut self, by: isize, len: usize) {
        self.cursor = self
            .cursor
            .saturating_add_signed(by)
            .min(len.saturating_sub(1));
    }

    /// Move the cursor one line down or up, going round at the ends of a list of `len`
    /// lines: down from its last line is its first, and up from its first is its last.
    pub fn step_round(&mut self, down: bool, len: usize) {
        let last = len.saturating_sub(1);
        // A cursor past the end of the list, which `settle` has yet to bring back, counts
        // as on its last line.
        let at = self.cursor.min(last);
        self.cursor = match (down, at) {
            (true, at) if at == last => 0,
            (true, at) => at + 1,
            (false, 0) => last,
            (false, at) => at - 1,
        };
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
        let margin = Self::margin(height);
        if self.cursor < self.top + margin {
            self.top = self.cursor.saturating_sub(margin);
        } else if self.cursor + margin >= self.top + height {
            self.top = self.cursor + margin + 1 - height;
        }
        // No empty lines under the list while there are lines above the screen to show.
        self.top = self.top.min(len.saturating_sub(height));
    }

    /// Move the part on screen `by` lines, the way a wheel does: at once, and not only when
    /// the cursor has come to the edge. The cursor is taken along only as far as it must
    /// go to stay on screen with some lines around it, which is where `settle` wants it.
    pub fn roll(&mut self, by: isize, len: usize, height: usize) {
        let last_top = len.saturating_sub(height);
        self.top = self.top.saturating_add_signed(by).min(last_top);
        if height == 0 || len == 0 {
            return;
        }
        let margin = Self::margin(height);
        let last_shown = (self.top + height - 1).min(len - 1);
        // At either end of the list there is nothing further to keep in sight.
        let lowest = if self.top == 0 { 0 } else { self.top + margin };
        let highest = if self.top == last_top {
            last_shown
        } else {
            last_shown.saturating_sub(margin)
        };
        self.cursor = self.cursor.clamp(lowest, highest.max(lowest));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(count: usize) -> Playlist {
        let tracks = (0..count).map(|n| PathBuf::from(format!("/m/{n}.mp3")));
        Playlist::new(tracks.collect(), None)
    }

    #[test]
    fn a_wheel_moves_what_is_on_screen_and_the_cursor_only_when_it_must() {
        // A hundred lines, ten of them on screen, the cursor in the middle of those.
        let mut scroll = Scroll { cursor: 5, top: 0 };
        scroll.roll(3, 100, 10);
        assert_eq!(scroll, Scroll { cursor: 5, top: 3 });
        // It is taken along once it would be less than two lines from the edge.
        scroll.roll(3, 100, 10);
        assert_eq!(scroll, Scroll { cursor: 8, top: 6 });
        scroll.roll(-3, 100, 10);
        assert_eq!(scroll, Scroll { cursor: 8, top: 3 });
        scroll.roll(-3, 100, 10);
        assert_eq!(scroll, Scroll { cursor: 7, top: 0 });
        // Drawing the list leaves all of that as it is.
        let rolled = scroll;
        scroll.settle(100, 10);
        assert_eq!(scroll, rolled);

        // It stops at the ends, where the cursor may go to the very first and last line.
        scroll.roll(-3, 100, 10);
        assert_eq!(scroll, Scroll { cursor: 7, top: 0 });
        scroll.cursor = 0;
        scroll.roll(isize::MAX, 100, 10);
        assert_eq!(
            scroll,
            Scroll {
                cursor: 92,
                top: 90
            }
        );
        scroll.cursor = 99;
        scroll.roll(1, 100, 10);
        assert_eq!(
            scroll,
            Scroll {
                cursor: 99,
                top: 90
            }
        );
        scroll.settle(100, 10);
        assert_eq!(
            scroll,
            Scroll {
                cursor: 99,
                top: 90
            }
        );
    }

    #[test]
    fn a_wheel_does_nothing_to_a_list_that_is_all_on_screen() {
        let mut scroll = Scroll { cursor: 2, top: 0 };
        scroll.roll(3, 4, 10);
        assert_eq!(scroll, Scroll { cursor: 2, top: 0 });
        scroll.roll(-3, 0, 10);
        assert_eq!(scroll, Scroll { cursor: 2, top: 0 });
        // A screen with no room for the list at all.
        scroll.roll(3, 40, 0);
        assert_eq!(scroll, Scroll { cursor: 2, top: 3 });
        // And one of a single line, which has no room for lines around the cursor.
        let mut scroll = Scroll { cursor: 0, top: 0 };
        scroll.roll(3, 40, 1);
        assert_eq!(scroll, Scroll { cursor: 3, top: 3 });
    }

    #[test]
    fn a_playlist_knows_whether_it_is_what_its_file_holds() {
        let chill = Saved {
            name: "chill".into(),
            path: "/lists/chill.m3u8".into(),
        };
        // Fresh from the command line it has no name, and nothing to differ from.
        let mut playlist = list(3);
        assert_eq!(playlist.saved(), None);
        assert!(!playlist.changed());
        // Nothing of these changes it.
        playlist.set_playing(Some(1));
        playlist.add(Vec::new());
        assert_eq!(playlist.remove(7), None);
        assert_eq!(playlist.shift(0, false), None);
        assert!(!playlist.changed());
        // Each of these does, and saving makes it the same as its file again.
        playlist.add(vec!["/m/new.mp3".into()]);
        assert!(playlist.changed());
        playlist.set_saved(chill.clone());
        assert_eq!(playlist.saved(), Some(&chill));
        assert!(!playlist.changed());
        playlist.remove(0);
        assert!(playlist.changed());
        playlist.set_saved(chill.clone());
        playlist.shift(0, true);
        assert!(playlist.changed());
        // One that was opened from a file starts out the same as the file.
        let opened = Playlist::new(vec!["/m/a.mp3".into()], Some(chill.clone()));
        assert_eq!(opened.saved(), Some(&chill));
        assert!(!opened.changed());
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

    fn names(playlist: &Playlist) -> Vec<&str> {
        let stems = playlist.tracks().iter().map(|path| path.file_stem());
        stems.map(|stem| stem.unwrap().to_str().unwrap()).collect()
    }

    #[test]
    fn removing_a_file_keeps_track_of_the_one_playing() {
        let mut playlist = list(5);
        playlist.set_playing(Some(2));
        // After it: nothing changes for the one playing.
        assert_eq!(playlist.remove(4), Some(PathBuf::from("/m/4.mp3")));
        assert_eq!(playlist.playing(), Some(2));
        // Before it: it moves up a place with the rest.
        assert_eq!(playlist.remove(0), Some(PathBuf::from("/m/0.mp3")));
        assert_eq!(playlist.playing(), Some(1));
        assert_eq!(names(&playlist), ["1", "2", "3"]);
        // The one playing itself: then none of the list is.
        assert_eq!(playlist.remove(1), Some(PathBuf::from("/m/2.mp3")));
        assert_eq!(playlist.playing(), None);
        assert_eq!(names(&playlist), ["1", "3"]);
        // A place there is no file at.
        assert_eq!(playlist.remove(2), None);
        assert_eq!(playlist.len(), 2);
        playlist.remove(0);
        playlist.remove(0);
        assert_eq!(playlist.remove(0), None);
    }

    #[test]
    fn a_file_moves_a_place_at_a_time_and_stops_at_the_ends() {
        let mut playlist = list(4);
        assert_eq!(playlist.shift(1, true), Some(2));
        assert_eq!(names(&playlist), ["0", "2", "1", "3"]);
        assert_eq!(playlist.shift(2, true), Some(3));
        assert_eq!(playlist.shift(3, true), None, "past the end of the list");
        assert_eq!(names(&playlist), ["0", "2", "3", "1"]);
        assert_eq!(playlist.shift(1, false), Some(0));
        assert_eq!(playlist.shift(0, false), None, "past the start of the list");
        assert_eq!(names(&playlist), ["2", "0", "3", "1"]);
        // Places there is no file at.
        assert_eq!(playlist.shift(4, false), None);
        assert_eq!(playlist.shift(9, true), None);
        assert_eq!(playlist.shift(usize::MAX, true), None);
        assert_eq!(Playlist::default().shift(0, true), None);
        assert_eq!(names(&playlist), ["2", "0", "3", "1"]);
    }

    #[test]
    fn the_file_that_plays_is_the_same_one_wherever_it_is_moved() {
        let mut playlist = list(3);
        playlist.set_playing(Some(1));
        // Moved itself.
        playlist.shift(1, true);
        assert_eq!(playlist.playing(), Some(2));
        assert_eq!(playlist.get(2), Some(Path::new("/m/1.mp3")));
        // Another one moved past it.
        playlist.shift(1, true);
        assert_eq!(playlist.playing(), Some(1));
        assert_eq!(playlist.get(1), Some(Path::new("/m/1.mp3")));
        // Two others changing places.
        let mut playlist = list(4);
        playlist.set_playing(Some(3));
        playlist.shift(0, true);
        assert_eq!(playlist.playing(), Some(3));
    }

    #[test]
    fn a_filter_wants_every_word_somewhere_in_the_title_or_the_path() {
        let path = Path::new("/music/Hackers OST/104 Voodoo People.flac");
        let title = "The Prodigy - Voodoo People";
        let passes = |typed: &str| matches(&filter_words(typed), title, path);
        assert!(passes(""));
        assert!(passes("   "));
        assert!(passes("voodoo"));
        assert!(passes("PRODIGY"));
        assert!(passes("people prodigy"), "words in another order");
        assert!(passes("hackers"), "the folder of the album");
        assert!(passes("104"));
        assert!(passes("vo pro ost"));
        assert!(passes(".flac"));
        assert!(!passes("orbital"));
        assert!(!passes("voodoo orbital"), "one word of two is not enough");
        assert!(!passes("voodoopeople"));
    }

    #[test]
    fn a_filter_knows_capitals_in_other_alphabets_too() {
        let words = filter_words("ÉTÉ  Über");
        assert_eq!(words, ["été", "über"]);
        assert!(matches(&words, "Un été ÜBER alles", Path::new("/m/x.mp3")));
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
    fn a_step_round_goes_from_one_end_of_the_list_to_the_other() {
        // Up from the first line is the last, and down from the last is the first.
        let mut scroll = Scroll::default();
        scroll.step_round(false, 10);
        assert_eq!(scroll.cursor, 9);
        scroll.step_round(true, 10);
        assert_eq!(scroll.cursor, 0);
        // Anywhere else it is a step of one line.
        scroll.step_round(true, 10);
        scroll.step_round(true, 10);
        assert_eq!(scroll.cursor, 2);
        scroll.step_round(false, 10);
        assert_eq!(scroll.cursor, 1);
        // The part on screen comes along when the list is next drawn.
        let mut scroll = Scroll::default();
        scroll.step_round(false, 100);
        scroll.settle(100, 10);
        assert_eq!(
            scroll,
            Scroll {
                cursor: 99,
                top: 90
            }
        );
        scroll.step_round(true, 100);
        scroll.settle(100, 10);
        assert_eq!(scroll, Scroll { cursor: 0, top: 0 });
    }

    #[test]
    fn steps_round_come_back_to_where_they_began_by_way_of_every_line() {
        for len in 1..8 {
            for start in 0..len {
                let mut scroll = Scroll {
                    cursor: start,
                    top: 0,
                };
                let mut seen = vec![false; len];
                for _ in 0..len {
                    let from = scroll.cursor;
                    scroll.step_round(true, len);
                    seen[scroll.cursor] = true;
                    // A step up takes back a step down.
                    let mut back = scroll;
                    back.step_round(false, len);
                    assert_eq!(back.cursor, from, "len {len} from {from}");
                }
                assert_eq!(scroll.cursor, start, "len {len}");
                assert!(seen.iter().all(|&seen| seen), "len {len} from {start}");
            }
        }
    }

    #[test]
    fn a_step_round_has_nowhere_to_go_in_a_list_of_one_line_or_none() {
        for len in [0, 1] {
            let mut scroll = Scroll::default();
            scroll.step_round(true, len);
            assert_eq!(scroll.cursor, 0, "down in {len}");
            scroll.step_round(false, len);
            assert_eq!(scroll.cursor, 0, "up in {len}");
        }
        // A cursor that a list left behind when it got shorter is on its last line.
        let mut scroll = Scroll { cursor: 30, top: 0 };
        scroll.step_round(false, 4);
        assert_eq!(scroll.cursor, 2);
        scroll.cursor = 30;
        scroll.step_round(true, 4);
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
