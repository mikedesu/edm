//! A way through the folders on disk to pick music from, with the arrow keys alone.
//!
//! Up and down move, right goes into a folder and left back out of it. Files and folders are
//! marked one after another, in this folder and in others, and all that is marked is taken
//! in one go.

use std::path::{Path, PathBuf};

use crate::library::{self, Entry};
use crate::playlist::Scroll;

/// Where the browser is, and what has been marked in it.
pub struct Browser {
    folder: PathBuf,
    /// The folders in it and then the music files, in order.
    entries: Vec<Entry>,
    /// Why the folder could not be read, if it could not.
    trouble: Option<String>,
    pub scroll: Scroll,
    /// What has been marked, in the order it was marked in.
    marked: Vec<PathBuf>,
}

impl Browser {
    /// Start in `folder`.
    pub fn open(folder: &Path) -> Self {
        let mut browser = Self {
            folder: PathBuf::new(),
            entries: Vec::new(),
            trouble: None,
            scroll: Scroll::default(),
            marked: Vec::new(),
        };
        browser.go_to(folder);
        browser
    }

    /// Show `folder`, from its top. A folder that cannot be read shows as empty, with the
    /// reason kept, and the way back out of it still works.
    fn go_to(&mut self, folder: &Path) {
        self.folder = folder.to_path_buf();
        self.scroll = Scroll::default();
        match library::contents(folder) {
            Ok(entries) => {
                self.entries = entries;
                self.trouble = None;
            }
            Err(e) => {
                self.entries = Vec::new();
                self.trouble = Some(e.to_string());
            }
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Why the folder could not be read, if it could not.
    pub fn trouble(&self) -> Option<&str> {
        self.trouble.as_deref()
    }

    pub fn marked(&self) -> &[PathBuf] {
        &self.marked
    }

    /// Move the cursor `by` lines, as far as the ends of the folder.
    pub fn step(&mut self, by: isize) {
        self.scroll.step(by, self.entries.len());
    }

    /// Move the cursor a line down or up. From the last line of the folder down is the
    /// first, and from the first up is the last.
    pub fn step_round(&mut self, down: bool) {
        self.scroll.step_round(down, self.entries.len());
    }

    fn under_cursor(&self) -> Option<&Entry> {
        self.entries.get(self.scroll.cursor)
    }

    /// The right arrow: go into the folder under the cursor, or mark the file under it.
    pub fn forward(&mut self) {
        match self.under_cursor() {
            Some(entry) if entry.folder => {
                let folder = entry.path.clone();
                self.go_to(&folder);
            }
            Some(_) => self.mark(),
            None => {}
        }
    }

    /// The left arrow: go out to the folder above, with the cursor on the one just left.
    pub fn back(&mut self) {
        let Some(above) = self.folder.parent().map(Path::to_path_buf) else {
            return;
        };
        let left = std::mem::take(&mut self.folder);
        self.go_to(&above);
        // A hidden folder is not listed in the one above it. The cursor then stays at the top.
        let was = self.entries.iter().position(|entry| entry.path == left);
        self.scroll.cursor = was.unwrap_or(0);
    }

    /// Mark what is under the cursor, or take its mark off again, and go on to the next
    /// line, so that a run of files is marked by holding the key down.
    pub fn mark(&mut self) {
        self.toggle();
        self.step(1);
    }

    /// Mark what is under the cursor, or take its mark off again.
    fn toggle(&mut self) {
        let Some(entry) = self.under_cursor() else {
            return;
        };
        let path = entry.path.clone();
        match self.marked.iter().position(|marked| *marked == path) {
            Some(place) => {
                self.marked.remove(place);
            }
            None => self.marked.push(path),
        }
    }

    /// A click on line `line` of the folder: go into a folder, or mark a file or take its
    /// mark off again. The cursor goes to that line and stays there, where the right arrow
    /// goes on to the next. A line with nothing on it is left alone.
    pub fn click(&mut self, line: usize) {
        let Some(entry) = self.entries.get(line) else {
            return;
        };
        self.scroll.cursor = line;
        if entry.folder {
            let folder = entry.path.clone();
            self.go_to(&folder);
        } else {
            self.toggle();
        }
    }

    /// What Enter takes: everything that is marked, or what is under the cursor when
    /// nothing is. A folder among them stands for the music in it.
    pub fn chosen(&self) -> Vec<PathBuf> {
        if !self.marked.is_empty() {
            return self.marked.clone();
        }
        self.under_cursor()
            .map(|entry| entry.path.clone())
            .into_iter()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::testing::Scratch;

    /// A folder with two albums, a file of its own and things that are not music.
    fn music() -> Scratch {
        let scratch = Scratch::new();
        for name in [
            "lib/album/1 one.mp3",
            "lib/album/2 two.mp3",
            "lib/album/10 ten.mp3",
            "lib/album/cover.jpg",
            "lib/other/a.flac",
            "lib/loose.ogg",
            "lib/notes.txt",
            "lib/.hidden/secret.mp3",
        ] {
            scratch.file(name);
        }
        scratch
    }

    fn names(browser: &Browser) -> Vec<&str> {
        let entries = browser.entries().iter();
        entries.map(|entry| entry.name.as_str()).collect()
    }

    fn under_cursor(browser: &Browser) -> Option<&str> {
        browser.under_cursor().map(|entry| entry.name.as_str())
    }

    #[test]
    fn a_folder_shows_its_folders_and_then_its_music() {
        let scratch = music();
        let browser = Browser::open(&scratch.path().join("lib"));
        assert_eq!(names(&browser), ["album", "other", "loose.ogg"]);
        assert_eq!(browser.folder(), scratch.path().join("lib"));
        assert_eq!(browser.trouble(), None);
        assert_eq!(under_cursor(&browser), Some("album"));
    }

    #[test]
    fn right_goes_into_a_folder_and_left_comes_back_out_onto_it() {
        let scratch = music();
        let mut browser = Browser::open(&scratch.path().join("lib"));
        browser.step(1);
        browser.forward();
        assert_eq!(browser.folder(), scratch.path().join("lib/other"));
        assert_eq!(names(&browser), ["a.flac"]);
        browser.back();
        assert_eq!(browser.folder(), scratch.path().join("lib"));
        assert_eq!(under_cursor(&browser), Some("other"));
        // And further out, onto the folder that was left.
        browser.back();
        assert_eq!(browser.folder(), scratch.path());
        assert_eq!(under_cursor(&browser), Some("lib"));
    }

    #[test]
    fn there_is_no_way_out_of_the_top_of_the_disk() {
        let mut browser = Browser::open(Path::new("/"));
        browser.back();
        assert_eq!(browser.folder(), Path::new("/"));
    }

    #[test]
    fn coming_out_of_a_hidden_folder_leaves_the_cursor_at_the_top() {
        let scratch = music();
        let mut browser = Browser::open(&scratch.path().join("lib/.hidden"));
        assert_eq!(names(&browser), ["secret.mp3"]);
        browser.back();
        assert_eq!(under_cursor(&browser), Some("album"));
    }

    #[test]
    fn a_folder_that_cannot_be_read_says_why_and_can_be_left() {
        let scratch = music();
        let mut browser = Browser::open(&scratch.path().join("lib/gone"));
        assert!(browser.entries().is_empty());
        assert!(browser.trouble().is_some());
        browser.forward();
        browser.mark();
        assert!(browser.chosen().is_empty());
        browser.back();
        assert_eq!(names(&browser), ["album", "other", "loose.ogg"]);
        assert_eq!(browser.trouble(), None);
    }

    #[test]
    fn right_on_a_file_marks_it_and_goes_on_to_the_next() {
        let scratch = music();
        let album = scratch.path().join("lib/album");
        let mut browser = Browser::open(&album);
        assert_eq!(names(&browser), ["1 one.mp3", "2 two.mp3", "10 ten.mp3"]);
        browser.forward();
        browser.forward();
        assert_eq!(
            browser.marked(),
            [album.join("1 one.mp3"), album.join("2 two.mp3")]
        );
        assert_eq!(under_cursor(&browser), Some("10 ten.mp3"));
        // On the last line the cursor has nowhere to go on to, and a second press takes
        // the mark off again.
        browser.forward();
        assert_eq!(browser.marked().len(), 3);
        browser.forward();
        assert_eq!(
            browser.marked(),
            [album.join("1 one.mp3"), album.join("2 two.mp3")]
        );
    }

    #[test]
    fn the_cursor_goes_round_at_the_ends_of_a_folder_and_a_mark_does_not_take_it_round() {
        let scratch = music();
        let album = scratch.path().join("lib/album");
        let mut browser = Browser::open(&album);
        browser.step_round(false);
        assert_eq!(under_cursor(&browser), Some("10 ten.mp3"));
        browser.step_round(true);
        assert_eq!(under_cursor(&browser), Some("1 one.mp3"));
        // Marking goes on to the next line and stops at the last: held down, the key marks
        // to the end of the folder and does not come round to take the marks off again.
        for _ in 0..3 {
            browser.mark();
        }
        assert_eq!(browser.marked().len(), 3);
        assert_eq!(under_cursor(&browser), Some("10 ten.mp3"));
        // A folder with nothing in it has nowhere to go round to.
        let mut empty = Browser::open(&scratch.folder("empty"));
        empty.step_round(true);
        empty.step_round(false);
        assert_eq!(under_cursor(&empty), None);
    }

    #[test]
    fn marks_are_kept_from_one_folder_to_the_next_in_the_order_made() {
        let scratch = music();
        let lib = scratch.path().join("lib");
        let mut browser = Browser::open(&lib.join("other"));
        browser.mark();
        browser.back();
        browser.back();
        browser.forward();
        // In `lib` again: mark the folder `album` whole, and the loose file.
        browser.mark();
        browser.step(1);
        browser.mark();
        assert_eq!(
            browser.chosen(),
            [
                lib.join("other/a.flac"),
                lib.join("album"),
                lib.join("loose.ogg")
            ]
        );
    }

    #[test]
    fn with_nothing_marked_enter_takes_what_is_under_the_cursor() {
        let scratch = music();
        let lib = scratch.path().join("lib");
        let mut browser = Browser::open(&lib);
        assert_eq!(browser.chosen(), [lib.join("album")]);
        browser.step(2);
        assert_eq!(browser.chosen(), [lib.join("loose.ogg")]);
        // Once something is marked, the cursor no longer counts.
        browser.step(-2);
        browser.mark();
        browser.step(5);
        assert_eq!(browser.chosen(), [lib.join("album")]);
        // And an empty folder has nothing to take.
        let empty = scratch.folder("empty");
        assert!(Browser::open(&empty).chosen().is_empty());
    }
}
