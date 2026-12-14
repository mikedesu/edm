//! The playlist: the files to play, in the order they play in, which of them is playing,
//! and the changes made to it, to be taken back and made again.
//!
//! Nothing here knows of sound or of the terminal.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::library::Saved;

/// Lines kept in view above and below the cursor of a list while there are more that way,
/// so that what comes next can be seen before the cursor gets there.
const MARGIN: usize = 2;

/// How many changes are kept to be taken back, as many as vim keeps. When another is made,
/// the oldest is let go of.
const KEPT: usize = 1000;

/// The files to play. A file can be in it more than once.
#[derive(Debug)]
pub struct Playlist {
    tracks: Vec<PathBuf>,
    /// The addition each file came in, by the number of that change: 0 for none that can be
    /// taken back, as for the files it began with and those read in for them.
    came_in: Vec<u64>,
    /// The order the files play in when they are shuffled: every place in `tracks` once, in
    /// its turn. It is made with the playlist and kept as files are added, removed and
    /// moved, so that the shuffle is there the moment it is turned on, and the files still to
    /// come are the ones they were.
    shuffled: Vec<usize>,
    /// The turn in `shuffled` of each place in `tracks`: the same, the other way round.
    turns: Vec<usize>,
    /// What shuffles the files in.
    dice: Dice,
    /// Which file is playing, as its place in `tracks`.
    playing: Option<usize>,
    /// The name it goes by and the file that holds it, once it has been saved or if it was
    /// opened from a file. Until then it has no name and is kept nowhere.
    saved: Option<Saved>,
    /// The change after which it is what its file holds, by its number, 0 for as it began.
    /// `None` once it has changed in a way that taking back does not undo.
    clean: Option<u64>,
    /// The changes made to it, the last last: what taking back takes back.
    done: VecDeque<Change>,
    /// The changes taken back, the last of them last: what making again makes again. Any
    /// change made lets go of them.
    undone: Vec<Change>,
    /// The number of the last change made. Each is one more than the one before.
    made: u64,
    /// The number of the last change let go of for want of room, 0 for none. Taking back
    /// stops at what the playlist was after it.
    forgotten: u64,
}

/// A change made to a playlist, to be taken back, and made again.
#[derive(Debug)]
struct Change {
    number: u64,
    edit: Edit,
}

#[derive(Debug)]
enum Edit {
    /// The file `path` was taken out from `place`, where it had the turn `turn` in the
    /// shuffle and had come in the addition `came_in`.
    Removed {
        place: usize,
        path: PathBuf,
        turn: usize,
        came_in: u64,
    },
    /// A file went from `from` to `to`, a place at a time.
    Moved { from: usize, to: usize },
    /// Files came in, each marked with the number of this change, at once or by and by.
    /// Taken back, they are kept in `out` with their places and turns, in the order they
    /// were taken out in, to be put back the other way round.
    Added { out: Vec<(usize, PathBuf, usize)> },
    /// Another playlist was opened in place of this one, which is kept in `other`.
    Opened { other: Box<Content> },
}

/// A playlist as a whole, as it is put away when another is opened in its place.
#[derive(Debug)]
struct Content {
    tracks: Vec<PathBuf>,
    came_in: Vec<u64>,
    shuffled: Vec<usize>,
    turns: Vec<usize>,
    playing: Option<usize>,
    saved: Option<Saved>,
    clean: Option<u64>,
    here: Here,
}

/// Where the one playing a playlist was in it: the place of the file under the cursor,
/// and how far into the file playing, in seconds. A playlist that is put away keeps it, for
/// when it comes back.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Here {
    pub cursor: usize,
    pub at: f64,
}

/// What taking back a change did, or making it again.
#[derive(Debug, PartialEq)]
pub enum Stepped {
    /// A file that was removed was put back, or taken out again: the file, and its place.
    Removal { path: PathBuf, place: usize },
    /// A file that was moved went back, or the same way again: the file, and its place now.
    Move { path: PathBuf, place: usize },
    /// The files of an addition were taken out, or put back: how many, the place of the
    /// first of them, and the number of the addition, which they were marked with.
    Addition {
        count: usize,
        place: usize,
        number: u64,
    },
    /// The playlist that was there before another was opened came back, or the one
    /// opened did: where the one playing it was in it.
    Opening { here: Here },
}

impl Default for Playlist {
    fn default() -> Self {
        Self::new(Vec::new(), None)
    }
}

impl Playlist {
    /// A playlist of `tracks`, which was read from the file in `saved` if there is one.
    pub fn new(tracks: Vec<PathBuf>, saved: Option<Saved>) -> Self {
        let mut dice = Dice::new();
        let shuffled = shuffle(tracks.len(), &mut dice);
        Self {
            came_in: vec![0; tracks.len()],
            tracks,
            turns: turns_of(&shuffled),
            shuffled,
            dice,
            playing: None,
            saved,
            clean: Some(0),
            done: VecDeque::new(),
            undone: Vec::new(),
            made: 0,
            forgotten: 0,
        }
    }

    /// The name it goes by and the file that holds it, if it has them.
    pub fn saved(&self) -> Option<&Saved> {
        self.saved.as_ref()
    }

    /// Whether it has been changed since it was read or written: whether it is anything
    /// other than what its file holds. Taking back what was done since makes it the same
    /// again.
    pub fn changed(&self) -> bool {
        self.clean != Some(self.state())
    }

    /// Note that it has just been written to the file in `saved`, under the name there.
    pub fn set_saved(&mut self, saved: Saved) {
        self.saved = Some(saved);
        self.clean = Some(self.state());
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

    /// Make an addition: a change that files come in by, with [`Self::add_to`], at once or
    /// by and by. Taken back, it takes out every file that came in by it. Returns its
    /// number, for the files to go by.
    pub fn addition(&mut self) -> u64 {
        self.record(Edit::Added { out: Vec::new() })
    }

    /// Put `files` at the end of the list, as part of the addition numbered `addition`:
    /// 0 for none that can be taken back. Returns the place of the first of them.
    ///
    /// In the shuffle each comes at a turn of its own among those after the file playing,
    /// so that it is heard before the shuffle comes round again.
    pub fn add_to(&mut self, addition: u64, files: Vec<PathBuf>) -> usize {
        let first = self.tracks.len();
        // What the file holds is no longer what the playlist is after any change of which
        // these are part.
        if !files.is_empty() && self.clean.is_some_and(|clean| clean >= addition) {
            self.clean = None;
        }
        self.came_in.resize(first + files.len(), addition);
        self.tracks.extend(files);
        let after = self.playing.map_or(0, |playing| self.turns[playing] + 1);
        for place in first..self.tracks.len() {
            let turn = after + self.dice.below(self.shuffled.len() - after + 1);
            self.shuffled.insert(turn, place);
        }
        self.turns = turns_of(&self.shuffled);
        first
    }

    /// Take the file at place `index` out of the list, and return it. If it was the one
    /// playing, no file of the list is playing after this: what comes of the sound is for
    /// the caller to say.
    pub fn remove(&mut self, index: usize) -> Option<PathBuf> {
        if index >= self.tracks.len() {
            return None;
        }
        let (path, turn, came_in) = self.take(index);
        let edit = Edit::Removed {
            place: index,
            path: path.clone(),
            turn,
            came_in,
        };
        self.record(edit);
        Some(path)
    }

    /// Move the file at place `index` one place down the list, or up it. Returns its new
    /// place, or `None` if it is at the end of the list that way already. The file that is
    /// playing goes on being the one playing, wherever it ends up.
    ///
    /// The moves of one file one after another are one change, so that a file carried off
    /// with the mouse or the keys goes back in one go, wherever it went on the way.
    pub fn shift(&mut self, index: usize, down: bool) -> Option<usize> {
        let to = if down {
            index.checked_add(1).filter(|&to| to < self.tracks.len())?
        } else {
            index.checked_sub(1).filter(|_| index < self.tracks.len())?
        };
        self.swap_places(index, to);
        // Not across a save: what its file holds is a state to come back to.
        match self.done.pop_back() {
            Some(Change {
                number,
                edit: Edit::Moved { from, to: last },
            }) if last == index && self.clean != Some(number) => {
                self.undone.clear();
                // Back where it began, it is no change at all.
                if from != to {
                    self.made += 1;
                    let edit = Edit::Moved { from, to };
                    self.done.push_back(Change {
                        number: self.made,
                        edit,
                    });
                }
            }
            top => {
                self.done.extend(top);
                self.record(Edit::Moved { from: index, to });
            }
        }
        Some(to)
    }

    /// Put another playlist in place of this one: `tracks`, as read from the file in
    /// `saved`. Taking that back puts this one back, with `here`, where the one playing it
    /// was in it.
    pub fn open(&mut self, tracks: Vec<PathBuf>, saved: Option<Saved>, here: Here) {
        let shuffled = shuffle(tracks.len(), &mut self.dice);
        let mut other = Box::new(Content {
            came_in: vec![0; tracks.len()],
            tracks,
            turns: turns_of(&shuffled),
            shuffled,
            playing: None,
            saved,
            clean: None,
            here: Here::default(),
        });
        self.swap(&mut other, here);
        self.clean = Some(self.record(Edit::Opened { other }));
    }

    /// The places of the files that taking back the last change would take out of the
    /// list, or with `back` false making again the last change taken back, from the first:
    /// those of an addition, or a file that was removed.
    pub fn taking_out(&self, back: bool) -> Vec<usize> {
        match (back, self.done.back(), self.undone.last()) {
            (
                true,
                Some(Change {
                    number,
                    edit: Edit::Added { .. },
                }),
                _,
            ) => self.marked(*number),
            (
                false,
                _,
                Some(Change {
                    edit: Edit::Removed { place, .. },
                    ..
                }),
            ) => vec![*place],
            _ => Vec::new(),
        }
    }

    /// Take back the last change made, or with `back` false make again the last one taken
    /// back. `here` is where the one playing the playlist is in it, which a playlist that
    /// is put away keeps. Returns what was done, or `None` when there is nothing to do.
    pub fn step(&mut self, back: bool, here: Here) -> Option<Stepped> {
        let mut change = match back {
            true => self.done.pop_back()?,
            false => self.undone.pop()?,
        };
        let number = change.number;
        let stepped = match &mut change.edit {
            Edit::Removed {
                place,
                path,
                turn,
                came_in,
            } => {
                if back {
                    self.put(*place, path.clone(), *turn, *came_in);
                } else {
                    self.take(*place);
                }
                let (path, place) = (path.clone(), *place);
                Stepped::Removal { path, place }
            }
            Edit::Moved { from, to } => {
                let (from, place) = if back { (*to, *from) } else { (*from, *to) };
                self.carry(from, place);
                let path = self.tracks[place].clone();
                Stepped::Move { path, place }
            }
            Edit::Added { out } if back => {
                let places = self.marked(number);
                let place = places.first().copied().unwrap_or(self.tracks.len());
                for &place in places.iter().rev() {
                    let (path, turn, _) = self.take(place);
                    out.push((place, path, turn));
                }
                let count = places.len();
                Stepped::Addition {
                    count,
                    place,
                    number,
                }
            }
            Edit::Added { out } => {
                let count = out.len();
                let place = out.last().map_or(self.tracks.len(), |(place, ..)| *place);
                for (place, path, turn) in out.drain(..).rev() {
                    self.put(place, path, turn, number);
                }
                Stepped::Addition {
                    count,
                    place,
                    number,
                }
            }
            Edit::Opened { other } => Stepped::Opening {
                here: self.swap(other, here),
            },
        };
        match back {
            true => self.undone.push(change),
            false => self.done.push_back(change),
        }
        Some(stepped)
    }

    /// Let go of the last change made while it is an addition that no file has come in by,
    /// and none is still to come in by: `coming` says which are to have more, by their
    /// numbers. Taking back has nothing to do for such a one, and it stands in the way of
    /// the change before.
    pub fn drop_empty(&mut self, coming: impl Fn(u64) -> bool) {
        while let Some(Change {
            number,
            edit: Edit::Added { .. },
        }) = self.done.back()
        {
            let number = *number;
            if coming(number) || self.came_in.contains(&number) {
                return;
            }
            self.done.pop_back();
            // It made no difference: the file holds what was there before it as well.
            if self.clean == Some(number) {
                self.clean = Some(self.state());
            }
        }
    }

    /// The place in the list of the file that is playing, if one is.
    pub fn playing(&self) -> Option<usize> {
        self.playing
    }

    /// Note which file is playing. A place past the end of the list is taken as none.
    pub fn set_playing(&mut self, playing: Option<usize>) {
        self.playing = playing.filter(|&index| index < self.tracks.len());
    }

    /// When the file at `place` comes, counted from nought, in the order the files play in:
    /// its place itself, or with them `shuffled` its turn in the shuffle.
    pub fn turn(&self, place: usize, shuffled: bool) -> usize {
        if shuffled { self.turns[place] } else { place }
    }

    /// The place of the file whose `turn` it is in the order the files play in, which is
    /// the turn itself unless they are `shuffled`.
    pub fn at_turn(&self, turn: usize, shuffled: bool) -> usize {
        if shuffled { self.shuffled[turn] } else { turn }
    }

    /// Make the file at `place` the first of the shuffle, with the others after it as they
    /// were shuffled, from there on and round. A shuffle begun from a file then goes through
    /// all the others before it comes back to it.
    pub fn shuffle_from(&mut self, place: usize) {
        if let Some(&turn) = self.turns.get(place) {
            self.shuffled.rotate_left(turn);
            self.turns = turns_of(&self.shuffled);
        }
    }

    /// The number of the change after which the playlist is what it is, 0 for none.
    fn state(&self) -> u64 {
        self.done
            .back()
            .map_or(self.forgotten, |change| change.number)
    }

    /// Note a change that has just been made, as the last there is to take back. What was
    /// taken back can no longer be made again. Returns its number.
    fn record(&mut self, edit: Edit) -> u64 {
        self.undone.clear();
        self.made += 1;
        self.done.push_back(Change {
            number: self.made,
            edit,
        });
        if self.done.len() > KEPT
            && let Some(oldest) = self.done.pop_front()
        {
            self.forgotten = oldest.number;
        }
        self.made
    }

    /// The places of the files that came in by the addition numbered `addition`, from the
    /// first.
    fn marked(&self, addition: u64) -> Vec<usize> {
        let places = 0..self.tracks.len();
        places
            .filter(|&place| self.came_in[place] == addition)
            .collect()
    }

    /// Take the file at `place` out of the list, and return it, with the turn it had in the
    /// shuffle and the addition it came in. Its turn goes with it, and the others keep
    /// theirs. If it was the one playing, none is after this.
    fn take(&mut self, place: usize) -> (PathBuf, usize, u64) {
        self.playing = match self.playing {
            Some(playing) if playing == place => None,
            Some(playing) if playing > place => Some(playing - 1),
            playing => playing,
        };
        let turn = self.turns[place];
        self.shuffled.remove(turn);
        for other in &mut self.shuffled {
            if *other > place {
                *other -= 1;
            }
        }
        self.turns = turns_of(&self.shuffled);
        (self.tracks.remove(place), turn, self.came_in.remove(place))
    }

    /// Put `path` in at `place`, and at `turn` in the shuffle, as a file that came in the
    /// addition `came_in`. The one playing goes on being the one playing.
    ///
    /// Both are where the file was when it was taken out, and changes are taken back from
    /// the last, so that both are there to be had: what came in since came at the end.
    fn put(&mut self, place: usize, path: PathBuf, turn: usize, came_in: u64) {
        self.tracks.insert(place, path);
        self.came_in.insert(place, came_in);
        for other in &mut self.shuffled {
            if *other >= place {
                *other += 1;
            }
        }
        self.shuffled.insert(turn, place);
        self.turns = turns_of(&self.shuffled);
        if let Some(playing) = &mut self.playing
            && *playing >= place
        {
            *playing += 1;
        }
    }

    /// Change the places of the files at `index` and `to`. Each keeps its turn in the
    /// shuffle, and the one playing goes on being the one playing.
    fn swap_places(&mut self, index: usize, to: usize) {
        self.tracks.swap(index, to);
        self.came_in.swap(index, to);
        let (moved, other) = (self.turns[index], self.turns[to]);
        self.shuffled[moved] = to;
        self.shuffled[other] = index;
        self.turns.swap(index, to);
        self.playing = match self.playing {
            Some(playing) if playing == index => Some(to),
            Some(playing) if playing == to => Some(index),
            playing => playing,
        };
    }

    /// Move the file at `from` to `to`, a place at a time, as `shift` moves it.
    fn carry(&mut self, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            self.swap_places(at, at + 1);
            at += 1;
        }
        while at > to {
            self.swap_places(at, at - 1);
            at -= 1;
        }
    }

    /// Put `other` in place of what the playlist holds, and what it held in `other`, with
    /// `here`, where the one playing it was in it. Returns where they were in what comes
    /// back.
    fn swap(&mut self, other: &mut Content, here: Here) -> Here {
        std::mem::swap(&mut self.tracks, &mut other.tracks);
        std::mem::swap(&mut self.came_in, &mut other.came_in);
        std::mem::swap(&mut self.shuffled, &mut other.shuffled);
        std::mem::swap(&mut self.turns, &mut other.turns);
        std::mem::swap(&mut self.playing, &mut other.playing);
        std::mem::swap(&mut self.saved, &mut other.saved);
        std::mem::swap(&mut self.clean, &mut other.clean);
        std::mem::replace(&mut other.here, here)
    }
}

/// A shuffle of `count` places, by Fisher and Yates: from the last turn down, each takes
/// one of the places not yet taken.
fn shuffle(count: usize, dice: &mut Dice) -> Vec<usize> {
    let mut shuffled: Vec<usize> = (0..count).collect();
    for turn in (1..count).rev() {
        shuffled.swap(turn, dice.below(turn + 1));
    }
    shuffled
}

/// The turn of each place in a shuffle, from the places in their turns.
fn turns_of(shuffled: &[usize]) -> Vec<usize> {
    let mut turns = vec![0; shuffled.len()];
    for (turn, &place) in shuffled.iter().enumerate() {
        turns[place] = turn;
    }
    turns
}

/// Numbers with no pattern to them, to shuffle with: SplitMix64, which any seed will do for.
#[derive(Debug, Default)]
struct Dice(u64);

impl Dice {
    /// Seeded from the time of day, so that each run shuffles differently. Under test it
    /// shuffles the same way every time.
    fn new() -> Self {
        if cfg!(test) {
            return Self(0x5EED_F00D);
        }
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        Self(since.map_or(0, |since| since.as_nanos() as u64))
    }

    fn roll(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number from 0 up to but not including `bound`, which is above 0.
    fn below(&mut self, bound: usize) -> usize {
        ((u128::from(self.roll()) * bound as u128) >> 64) as usize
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

    impl Playlist {
        /// Put `files` at the end of the list, as an addition of their own. Returns the
        /// place of the first of them.
        fn add(&mut self, files: Vec<PathBuf>) -> usize {
            let addition = self.addition();
            self.add_to(addition, files)
        }
    }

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
        playlist.add_to(0, Vec::new());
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
        assert_eq!(playlist.add_to(0, Vec::new()), 4);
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

    /// The names of the files in the order of the shuffle.
    fn shuffled(playlist: &Playlist) -> Vec<String> {
        (0..playlist.len())
            .map(|turn| playlist.at_turn(turn, true))
            .map(|place| playlist.tracks[place].file_stem().unwrap())
            .map(|stem| stem.to_string_lossy().into_owned())
            .collect()
    }

    /// Whether the shuffle has every place of the list once, and each place its turn.
    fn is_a_shuffle(playlist: &Playlist) -> bool {
        let mut seen = vec![false; playlist.len()];
        playlist.shuffled.len() == playlist.len()
            && playlist.turns.len() == playlist.len()
            && playlist.shuffled.iter().enumerate().all(|(turn, &place)| {
                place < playlist.len()
                    && !std::mem::replace(&mut seen[place], true)
                    && playlist.turns[place] == turn
            })
    }

    #[test]
    fn a_shuffle_has_every_file_once_and_is_not_the_playlist_s_own_order() {
        for count in 0..30 {
            assert!(is_a_shuffle(&list(count)), "{count} files");
        }
        // Twenty files in their own order would be one shuffle in some 2 * 10^18.
        let playlist = list(20);
        assert_ne!(playlist.shuffled, (0..20).collect::<Vec<_>>());
        for place in 0..20 {
            assert_eq!(playlist.at_turn(playlist.turn(place, true), true), place);
            // Not shuffled, a turn is a place.
            assert_eq!(playlist.turn(place, false), place);
            assert_eq!(playlist.at_turn(place, false), place);
        }
    }

    #[test]
    fn the_dice_fall_evenly_and_never_off_the_board() {
        let mut dice = Dice(42);
        let mut counts = [0usize; 6];
        for _ in 0..60_000 {
            counts[dice.below(6)] += 1;
        }
        for count in counts {
            assert!((9_000..11_000).contains(&count), "{counts:?}");
        }
        assert_eq!(dice.below(1), 0);
        // Another seed, other numbers.
        let (mut one, mut other) = (Dice(1), Dice(2));
        assert!((0..4).all(|_| one.roll() != other.roll()));
    }

    #[test]
    fn files_added_are_shuffled_in_after_the_one_playing() {
        let mut playlist = list(10);
        playlist.set_playing(Some(4));
        let playing = playlist.turn(4, true);
        let before = shuffled(&playlist);
        let new = |count: usize| (0..count).map(|n| PathBuf::from(format!("/n/new{n}.mp3")));
        playlist.add(new(5).collect());
        assert!(is_a_shuffle(&playlist));
        for place in 10..15 {
            assert!(
                playlist.turn(place, true) > playing,
                "{place} comes too soon"
            );
        }
        // The others keep their turns among themselves, the one playing its own.
        let mut old = shuffled(&playlist);
        old.retain(|name| !name.starts_with("new"));
        assert_eq!(old, before);
        assert_eq!(playlist.turn(4, true), playing);

        // One at a time, each comes after the file playing, and it keeps its turn.
        let mut playlist = list(1);
        playlist.set_playing(Some(0));
        for (count, one) in new(30).enumerate() {
            playlist.add(vec![one]);
            assert_eq!(playlist.turn(0, true), 0, "after {count}");
        }
        assert!(is_a_shuffle(&playlist));

        // After the last of the shuffle, they can only come after it.
        let mut playlist = list(4);
        let last = playlist.at_turn(3, true);
        playlist.set_playing(Some(last));
        playlist.add(new(3).collect());
        assert!(is_a_shuffle(&playlist));
        assert_eq!(playlist.turn(last, true), 3);

        // With nothing playing, they come anywhere, before the first file as well.
        let mut playlist = list(1);
        for one in new(30) {
            playlist.add(vec![one]);
        }
        assert!(is_a_shuffle(&playlist));
        assert_ne!(playlist.turn(0, true), 0);
        assert_ne!(playlist.turn(0, true), 30, "and after the last one as well");
    }

    #[test]
    fn a_file_removed_leaves_the_others_their_order_in_the_shuffle() {
        let mut playlist = list(8);
        let mut before = shuffled(&playlist);
        playlist.remove(3);
        assert!(is_a_shuffle(&playlist));
        before.retain(|name| name != "3");
        assert_eq!(shuffled(&playlist), before);
        // Down to nothing, and past it.
        while playlist.len() > 0 {
            playlist.remove(playlist.len() / 2);
            assert!(is_a_shuffle(&playlist));
        }
        assert_eq!(playlist.remove(0), None);
    }

    #[test]
    fn a_file_moved_keeps_its_turn_in_the_shuffle() {
        let mut playlist = list(6);
        let before = shuffled(&playlist);
        playlist.shift(2, true);
        playlist.shift(5, false);
        playlist.shift(0, false);
        assert!(is_a_shuffle(&playlist));
        assert_eq!(shuffled(&playlist), before);
    }

    #[test]
    fn a_shuffle_begun_from_a_file_has_it_first_and_the_rest_round_from_there() {
        let mut playlist = list(9);
        let mut round = shuffled(&playlist);
        let place = playlist.at_turn(5, true);
        playlist.shuffle_from(place);
        assert_eq!(playlist.at_turn(0, true), place);
        assert!(is_a_shuffle(&playlist));
        round.rotate_left(5);
        assert_eq!(shuffled(&playlist), round);
        // A place there is no file at changes nothing.
        playlist.shuffle_from(9);
        assert_eq!(shuffled(&playlist), round);
    }

    /// Where the one playing was, for a step that has nothing to keep it for.
    const HERE: Here = Here { cursor: 0, at: 0.0 };

    fn back(playlist: &mut Playlist) -> Option<Stepped> {
        playlist.step(true, HERE)
    }

    fn again(playlist: &mut Playlist) -> Option<Stepped> {
        playlist.step(false, HERE)
    }

    /// What a step says of the file of this name, at this place, that was removed.
    fn removal(name: &str, place: usize) -> Option<Stepped> {
        let path = PathBuf::from(format!("/m/{name}.mp3"));
        Some(Stepped::Removal { path, place })
    }

    fn chill() -> Saved {
        Saved {
            name: "chill".into(),
            path: "/lists/chill.m3u8".into(),
        }
    }

    #[test]
    fn a_file_removed_is_put_back_where_it_was_in_its_turn_and_taken_out_again() {
        let mut playlist = list(6);
        playlist.set_playing(Some(4));
        let before = shuffled(&playlist);
        playlist.remove(2);
        assert_eq!(playlist.playing(), Some(3));
        assert_eq!(back(&mut playlist), removal("2", 2));
        assert_eq!(names(&playlist), ["0", "1", "2", "3", "4", "5"]);
        assert_eq!(shuffled(&playlist), before);
        assert_eq!(
            playlist.playing(),
            Some(4),
            "another file is the one playing"
        );
        // There is nothing before it to take back.
        assert_eq!(back(&mut playlist), None);
        assert_eq!(again(&mut playlist), removal("2", 2));
        assert_eq!(names(&playlist), ["0", "1", "3", "4", "5"]);
        assert_eq!(playlist.playing(), Some(3));
        assert!(is_a_shuffle(&playlist));
        assert_eq!(again(&mut playlist), None, "there is no more to make again");
        // The one playing came right after it.
        playlist.set_playing(Some(2));
        back(&mut playlist);
        assert_eq!(playlist.playing(), Some(3));
        again(&mut playlist);
        // Put back in a shuffle begun meanwhile from another file, and taken out again
        // while it plays.
        playlist.shuffle_from(4);
        back(&mut playlist);
        assert!(is_a_shuffle(&playlist));
        playlist.set_playing(Some(2));
        again(&mut playlist);
        assert_eq!(playlist.playing(), None);
        assert!(is_a_shuffle(&playlist));
    }

    #[test]
    fn changes_are_taken_back_from_the_last_and_made_again_in_their_order() {
        let mut playlist = list(5);
        fn state(playlist: &Playlist) -> (Vec<String>, Vec<String>) {
            let names = names(playlist).into_iter().map(String::from).collect();
            (names, shuffled(playlist))
        }
        let mut seen = vec![state(&playlist)];
        playlist.remove(1);
        seen.push(state(&playlist));
        playlist.shift(0, true);
        seen.push(state(&playlist));
        playlist.add(vec!["/m/x.mp3".into(), "/m/y.mp3".into()]);
        seen.push(state(&playlist));
        playlist.remove(4);
        seen.push(state(&playlist));
        for before in seen.iter().rev().skip(1) {
            assert!(back(&mut playlist).is_some());
            assert_eq!(&state(&playlist), before);
            assert!(is_a_shuffle(&playlist));
        }
        assert_eq!(back(&mut playlist), None);
        for after in &seen[1..] {
            assert!(again(&mut playlist).is_some());
            assert_eq!(&state(&playlist), after);
        }
        assert_eq!(again(&mut playlist), None);
        // A change made after some were taken back is the last now, and they can no longer
        // be made again.
        back(&mut playlist);
        back(&mut playlist);
        playlist.remove(0);
        assert_eq!(again(&mut playlist), None);
        assert!(back(&mut playlist).is_some());
        assert_eq!(state(&playlist), seen[2]);
    }

    #[test]
    fn the_moves_of_one_file_one_after_another_are_one_change() {
        let mut playlist = list(5);
        let before = shuffled(&playlist);
        playlist.shift(1, true);
        playlist.shift(2, true);
        playlist.shift(3, true);
        playlist.shift(4, false);
        assert_eq!(names(&playlist), ["0", "2", "3", "1", "4"]);
        let path = PathBuf::from("/m/1.mp3");
        let moved = |place| {
            Some(Stepped::Move {
                path: path.clone(),
                place,
            })
        };
        assert_eq!(back(&mut playlist), moved(1));
        assert_eq!(names(&playlist), ["0", "1", "2", "3", "4"]);
        assert_eq!(shuffled(&playlist), before);
        assert_eq!(back(&mut playlist), None);
        assert_eq!(again(&mut playlist), moved(3));
        assert_eq!(names(&playlist), ["0", "2", "3", "1", "4"]);
        // Another file moved is another change, and so is the first one moved after it.
        playlist.shift(0, true);
        playlist.shift(3, false);
        assert_eq!(names(&playlist), ["2", "0", "1", "3", "4"]);
        back(&mut playlist);
        assert_eq!(names(&playlist), ["2", "0", "3", "1", "4"]);
        back(&mut playlist);
        assert_eq!(names(&playlist), ["0", "2", "3", "1", "4"]);

        // Moved back where it began, a file has made no change at all.
        let mut playlist = list(3);
        playlist.shift(0, true);
        playlist.shift(1, false);
        assert!(!playlist.changed());
        assert_eq!(back(&mut playlist), None);
        // Nor does what was taken back stay to be made again.
        playlist.remove(2);
        back(&mut playlist);
        playlist.shift(0, true);
        playlist.shift(1, false);
        assert_eq!(again(&mut playlist), None);
        // A move that joins the one before is a change all the same: what was taken back
        // since is no longer there to be made again.
        playlist.shift(0, true);
        playlist.remove(2);
        back(&mut playlist);
        playlist.shift(1, true);
        assert_eq!(again(&mut playlist), None);
        assert_eq!(names(&playlist), ["1", "2", "0"]);

        // A move that joins one made before another that was taken back is a change of
        // its own, and not the one taken back, whatever was saved.
        let mut playlist = list(4);
        playlist.shift(0, true);
        playlist.shift(2, true);
        playlist.set_saved(chill());
        back(&mut playlist);
        playlist.shift(1, true);
        assert_eq!(names(&playlist), ["1", "2", "0", "3"]);
        assert!(playlist.changed());

        // Saved between two moves, the file goes back to where it was saved first.
        let mut playlist = list(3);
        playlist.shift(0, true);
        playlist.set_saved(chill());
        playlist.shift(1, true);
        assert_eq!(names(&playlist), ["1", "2", "0"]);
        back(&mut playlist);
        assert_eq!(names(&playlist), ["1", "0", "2"]);
        assert!(!playlist.changed());
        back(&mut playlist);
        assert_eq!(names(&playlist), ["0", "1", "2"]);
    }

    #[test]
    fn an_addition_taken_back_takes_out_every_file_that_came_in_by_it() {
        let mut playlist = list(3);
        let addition = playlist.addition();
        playlist.add_to(addition, vec!["/m/x.mp3".into(), "/m/y.mp3".into()]);
        // Something comes in between for no addition, as for a playlist the command line
        // named, and more by and by for this one.
        playlist.add_to(0, vec!["/m/c.mp3".into()]);
        playlist.add_to(addition, vec!["/m/z.mp3".into()]);
        playlist.set_playing(Some(3));
        let full = shuffled(&playlist);
        assert_eq!(playlist.taking_out(true), [3, 4, 6]);
        assert_eq!(playlist.taking_out(false), []);
        let stepped = Some(Stepped::Addition {
            count: 3,
            place: 3,
            number: addition,
        });
        assert_eq!(back(&mut playlist), stepped);
        assert_eq!(names(&playlist), ["0", "1", "2", "c"]);
        assert_eq!(playlist.playing(), None, "the one playing went with them");
        let mut rest = full.clone();
        rest.retain(|name| !["x", "y", "z"].contains(&name.as_str()));
        assert_eq!(shuffled(&playlist), rest);
        assert!(is_a_shuffle(&playlist));
        assert_eq!(playlist.taking_out(false), []);
        assert_eq!(again(&mut playlist), stepped);
        assert_eq!(names(&playlist), ["0", "1", "2", "x", "y", "c", "z"]);
        assert_eq!(shuffled(&playlist), full);
        // A file of it that was moved, and removed and put back, is still one of it.
        playlist.shift(4, false);
        playlist.remove(3);
        back(&mut playlist);
        back(&mut playlist);
        back(&mut playlist);
        assert_eq!(names(&playlist), ["0", "1", "2", "c"]);
        // Nothing of it in the list, and nothing taken out.
        let addition = playlist.addition();
        let none = Stepped::Addition {
            count: 0,
            place: 4,
            number: addition,
        };
        assert_eq!(back(&mut playlist), Some(none));
    }

    #[test]
    fn taking_out_names_what_a_step_would_take_out_of_the_list() {
        let mut playlist = list(3);
        assert_eq!(playlist.taking_out(true), []);
        assert_eq!(playlist.taking_out(false), []);
        playlist.remove(1);
        assert_eq!(
            playlist.taking_out(true),
            [],
            "a removal taken back puts a file in"
        );
        back(&mut playlist);
        assert_eq!(playlist.taking_out(false), [1]);
        playlist.shift(0, true);
        assert_eq!(playlist.taking_out(true), []);
        back(&mut playlist);
        assert_eq!(playlist.taking_out(false), []);
    }

    #[test]
    fn the_playlist_is_what_its_file_holds_again_once_what_was_done_since_is_taken_back() {
        let mut playlist = list(4);
        playlist.set_saved(chill());
        playlist.remove(0);
        assert!(playlist.changed());
        back(&mut playlist);
        assert!(!playlist.changed());
        again(&mut playlist);
        assert!(playlist.changed());
        playlist.set_saved(chill());
        back(&mut playlist);
        assert!(playlist.changed(), "the file is without it");
        again(&mut playlist);
        assert!(!playlist.changed());
        // Read in by an addition made before the playlist was saved, more is more than the
        // file holds, whatever is taken back.
        let addition = playlist.addition();
        playlist.add_to(addition, vec!["/m/x.mp3".into()]);
        playlist.set_saved(chill());
        playlist.add_to(addition, vec!["/m/y.mp3".into()]);
        assert!(playlist.changed());
        back(&mut playlist);
        again(&mut playlist);
        assert!(playlist.changed());
        // An addition made after it was saved is taken back whole, and leaves it the same.
        playlist.set_saved(chill());
        let addition = playlist.addition();
        playlist.add_to(addition, vec!["/m/z.mp3".into()]);
        assert!(playlist.changed());
        back(&mut playlist);
        assert!(!playlist.changed());
        // What comes in for no addition at all is there for good.
        playlist.add_to(0, vec!["/m/c.mp3".into()]);
        assert!(playlist.changed());
        again(&mut playlist);
        back(&mut playlist);
        assert!(playlist.changed());
    }

    #[test]
    fn a_playlist_opened_in_place_of_another_gives_way_to_it_again_as_it_was() {
        let mut playlist = list(4);
        playlist.set_playing(Some(2));
        playlist.remove(0);
        let before = shuffled(&playlist);
        let opened = vec!["/m/a.mp3".into(), "/m/b.mp3".into()];
        let left = Here {
            cursor: 1,
            at: 42.0,
        };
        playlist.open(opened, Some(chill()), left);
        assert_eq!(names(&playlist), ["a", "b"]);
        assert_eq!(playlist.saved(), Some(&chill()));
        assert!(!playlist.changed());
        assert_eq!(playlist.playing(), None);
        assert!(is_a_shuffle(&playlist));
        // What is added to it is taken back from it.
        playlist.add(vec!["/m/c.mp3".into()]);
        back(&mut playlist);
        assert_eq!(names(&playlist), ["a", "b"]);
        playlist.drop_empty(|_| false);
        let mine = shuffled(&playlist);
        playlist.set_playing(Some(1));
        let here = Here { cursor: 0, at: 7.5 };
        let stepped = playlist.step(true, here);
        assert_eq!(stepped, Some(Stepped::Opening { here: left }));
        assert_eq!(names(&playlist), ["1", "2", "3"]);
        assert_eq!(shuffled(&playlist), before);
        assert_eq!(playlist.saved(), None);
        assert!(playlist.changed());
        assert_eq!(playlist.playing(), Some(1));
        let there = Here { cursor: 1, at: 3.0 };
        assert_eq!(playlist.step(false, there), Some(Stepped::Opening { here }));
        assert_eq!(names(&playlist), ["a", "b"]);
        assert_eq!(shuffled(&playlist), mine);
        assert_eq!(playlist.saved(), Some(&chill()));
        assert!(!playlist.changed());
        assert_eq!(playlist.playing(), Some(1));
        // Taken back again, it is where it was this time, and taking back goes on into
        // what was done to the one before.
        let stepped = playlist.step(true, here);
        assert_eq!(stepped, Some(Stepped::Opening { here: there }));
        assert_eq!(back(&mut playlist), removal("0", 0));
        assert_eq!(names(&playlist), ["0", "1", "2", "3"]);
    }

    #[test]
    fn an_addition_that_nothing_came_in_by_is_let_go_of() {
        let mut playlist = list(3);
        playlist.remove(0);
        let addition = playlist.addition();
        // While something is to come in by it, it stays.
        playlist.drop_empty(|number| number == addition);
        let empty = Some(Stepped::Addition {
            count: 0,
            place: 2,
            number: addition,
        });
        assert_eq!(back(&mut playlist), empty);
        again(&mut playlist);
        playlist.set_saved(chill());
        playlist.drop_empty(|_| false);
        assert!(
            !playlist.changed(),
            "it made no difference to what the file holds"
        );
        assert_eq!(back(&mut playlist), removal("0", 0));
        // One that a file came in by stays.
        let addition = playlist.addition();
        playlist.add_to(addition, vec!["/m/x.mp3".into()]);
        playlist.drop_empty(|_| false);
        assert!(matches!(
            back(&mut playlist),
            Some(Stepped::Addition { count: 1, .. })
        ));
        // Several in a row go, as far as a change that was something, and what the file
        // holds is still what was saved before that.
        playlist.set_saved(chill());
        playlist.remove(0);
        playlist.addition();
        playlist.addition();
        playlist.drop_empty(|_| false);
        assert!(playlist.changed());
        assert_eq!(back(&mut playlist), removal("0", 0));
        assert!(!playlist.changed());
    }

    #[test]
    fn only_so_many_changes_are_kept_to_be_taken_back() {
        let mut playlist = list(1);
        for n in 0..KEPT + 3 {
            playlist.add(vec![PathBuf::from(format!("/n/{n}.mp3"))]);
        }
        let mut taken = 0;
        while back(&mut playlist).is_some() {
            taken += 1;
        }
        assert_eq!(taken, KEPT);
        assert_eq!(playlist.len(), 4, "the three made first are there for good");
        assert!(
            playlist.changed(),
            "as it began is further back than what is kept"
        );
        let mut made = 0;
        while again(&mut playlist).is_some() {
            made += 1;
        }
        assert_eq!(made, KEPT);
        assert_eq!(playlist.len(), KEPT + 4);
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
