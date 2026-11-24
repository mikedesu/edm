//! What the music player shows as text: the playlist, and the bar with the title and the time.
//!
//! Everything here draws from what it is handed and decides nothing.

use std::path::PathBuf;

use crate::NAME;
use crate::cover::Backdrop;
use crate::library::Entry;
use crate::playlist::Scroll;
use crate::tags::Tags;
use crate::term::{self, PanelId, Rgb8, Term};

/// What is behind the text.
pub const GROUND: Rgb8 = [0, 0, 0];

const TITLE: Rgb8 = [240, 240, 245];
const DETAIL: Rgb8 = [165, 165, 190];
const DIM: Rgb8 = [95, 95, 120];
const PLAYED: Rgb8 = [255, 70, 150];
/// What is behind the line the cursor is on.
const CURSOR: Rgb8 = [44, 44, 74];
/// A file that cannot be played.
const BAD: Rgb8 = [160, 95, 105];
/// A folder, where files are listed with folders.
const FOLDER: Rgb8 = [130, 170, 255];
/// Something that has been marked.
const MARKED: Rgb8 = [255, 200, 90];

/// A length of time as minutes and seconds, with hours when there are any.
pub fn clock_text(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Which lines of the terminal hold what, on a screen with a list on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The line of the heading. A rule goes on the line under it.
    pub heading: Option<u32>,
    /// The first line of the list, and how many lines it has.
    pub list: (u32, u32),
    /// The line that says what the keys do, and what has just happened.
    pub note: Option<u32>,
    /// Whether the bar with the title and the time has room. It takes the last two lines.
    pub bar: bool,
}

impl Frame {
    /// Share out a terminal of `rows` lines. The list is the last to give up its room: a
    /// small terminal loses the heading first, then the note, then the bar.
    pub fn of(rows: u32) -> Self {
        let bar = rows >= 3;
        let under = if bar { 2 } else { 0 };
        let note = (rows >= 5).then(|| rows - under - 1);
        let heading = (rows >= 8).then_some(0);
        let top = if heading.is_some() { 2 } else { 0 };
        let end = rows - under - u32::from(note.is_some());
        Self {
            heading,
            list: (top, end.saturating_sub(top)),
            note,
            bar,
        }
    }
}

/// The colour of a ground with the light of a cover added to it. A ground that has a
/// colour of its own, as the line of the cursor has, lets half of that light through: it
/// is lit already, and what is written on it has to be read all the same.
fn lit(ground: Rgb8, light: Rgb8) -> Rgb8 {
    let through = if ground == GROUND { 1 } else { 2 };
    [0, 1, 2].map(|part| ground[part].saturating_add(light[part] / through))
}

/// Write text at cell (`x`, `y`) in `colour` on `ground`, and over `cover` where one lies
/// there: its light is added to the ground, cell by cell. Returns the columns the text took.
fn write(
    term: &mut Term,
    cover: Option<&Backdrop>,
    (x, y): (u32, u32),
    text: &str,
    colour: Rgb8,
    ground: Rgb8,
) -> u32 {
    match cover {
        Some(cover) => {
            let ground = |column| lit(ground, cover.light(column, y));
            term.text_over(x, y, text, colour, &ground)
        }
        None => term.text(x, y, text, colour, ground),
    }
}

/// One line of the screen as it is written. Text goes on from the left, as far as where the
/// text at the right edge begins.
struct Line<'a> {
    term: &'a mut Term,
    y: u32,
    /// The column the next text from the left goes at, and the one it has to stop before.
    x: u32,
    end: u32,
    ground: Rgb8,
    /// The cover that lies behind the line, if one does.
    cover: Option<&'a Backdrop>,
}

impl<'a> Line<'a> {
    /// Start a line, with `ground` behind all of it.
    fn new(term: &'a mut Term, y: u32, ground: Rgb8) -> Self {
        Self::over(term, y, ground, None)
    }

    /// Start a line that is written over `cover` where the cover lies, with `ground`
    /// behind all of it. The cover shows through the ground.
    fn over(term: &'a mut Term, y: u32, ground: Rgb8, cover: Option<&'a Backdrop>) -> Self {
        let (cols, _) = term.size();
        let mut line = Self {
            term,
            y,
            x: 0,
            end: cols,
            ground,
            cover,
        };
        if ground != GROUND {
            line.write(0, &" ".repeat(cols as usize), ground);
        }
        line
    }

    /// Write text from column `x` on the ground of the line. Returns the columns it took.
    fn write(&mut self, x: u32, text: &str, colour: Rgb8) -> u32 {
        write(
            self.term,
            self.cover,
            (x, self.y),
            text,
            colour,
            self.ground,
        )
    }

    /// Put text at the right edge, or left of what is there already. It is kept whole while
    /// there is room, and text from the left stops short of it.
    fn right(&mut self, text: &str, colour: Rgb8) {
        let width = term::columns(text) as u32;
        let at = self.end.saturating_sub(width).max(self.x);
        let shown = term::fit(text, (self.end - at) as usize);
        self.write(at, &shown, colour);
        self.end = at;
    }

    /// Put text after what is there already, cut short if there is not the room for it.
    fn put(&mut self, text: &str, colour: Rgb8) {
        let shown = term::fit(text, (self.end - self.x) as usize);
        let taken = self.write(self.x, &shown, colour);
        self.x = (self.x + taken).min(self.end);
    }

    /// Put text after what is there already, losing its start if there is not the room.
    fn put_tail(&mut self, text: &str, colour: Rgb8) {
        let shown = term::fit_tail(text, (self.end - self.x) as usize);
        let taken = self.write(self.x, &shown, colour);
        self.x = (self.x + taken).min(self.end);
    }
}

/// Draw the heading: the name of the program, then `what` is on screen, then the `place`
/// on disk it shows if it shows one, and `right` at the right edge.
pub fn draw_heading(term: &mut Term, frame: &Frame, what: &str, place: Option<&str>, right: &str) {
    let Some(y) = frame.heading else {
        return;
    };
    let (cols, _) = term.size();
    let mut line = Line::new(term, y, GROUND);
    line.right(&format!("  {right} "), DETAIL);
    line.put(&format!(" {NAME}  "), PLAYED);
    line.put(what, TITLE);
    if let Some(place) = place {
        line.put("  ", TITLE);
        line.put_tail(place, DETAIL);
    }
    term.text(0, y + 1, &"─".repeat(cols as usize), DIM, GROUND);
}

/// What goes on the note line.
pub enum Note<'a> {
    /// What the keys do: each key, and what it does.
    Keys(&'a [(&'a str, &'a str)]),
    /// Something that has just happened.
    News(&'a str),
    /// Something that is being typed: what it is, what has been typed so far, and what
    /// there is to say about that, which goes at the right edge.
    Prompt {
        label: &'a str,
        typed: &'a str,
        hint: &'a str,
    },
}

/// Draw the note line.
pub fn draw_note(term: &mut Term, frame: &Frame, note: &Note) {
    let Some(y) = frame.note else {
        return;
    };
    let (cols, _) = term.size();
    let mut line = Line::new(term, y, GROUND);
    match note {
        Note::Keys(keys) => {
            for (key, does) in &keys[..keys_named(keys, cols)] {
                let (key, does) = key_as_written(key, does);
                line.put(&key, DETAIL);
                line.put(&does, DIM);
            }
        }
        Note::News(news) => line.put(&format!(" {news}"), TITLE),
        Note::Prompt { label, typed, hint } => {
            line.right(&format!("  {hint} "), DETAIL);
            line.put(&format!(" {label} "), PLAYED);
            // When there is more than fits, the end is what is being typed.
            line.put_tail(&format!("{typed}█"), TITLE);
        }
    }
}

/// A key and what it does, as the note line writes them one after another.
fn key_as_written(key: &str, does: &str) -> (String, String) {
    (format!(" {key}"), format!(" {does}  "))
}

/// How many of `keys`, from the first on, the note line of a terminal `cols` columns wide
/// names: those that fit on it whole. A key that does not is left out, and so is every key
/// after it: half of what a key does tells nobody what it does. The keys wanted most come
/// first, so it is the ones wanted least that a narrow terminal goes without.
pub fn keys_named(keys: &[(&str, &str)], cols: u32) -> usize {
    let mut end = 0;
    let fits = |(key, does): &&(&str, &str)| {
        let (key, does) = key_as_written(key, does);
        // The gap after what a key does is no part of it, and needs no room at the edge.
        let whole = end + (term::columns(&key) + term::columns(does.trim_end())) as u32;
        end += (term::columns(&key) + term::columns(&does)) as u32;
        whole <= cols
    };
    keys.iter().take_while(fits).count()
}

/// Which of `keys`, set out on the note line of a terminal `cols` columns wide, is at
/// column `x` of it: the place in `keys` of the key whose name or whose doing is written
/// there.
pub fn key_at(keys: &[(&str, &str)], x: u32, cols: u32) -> Option<usize> {
    let mut end = 0;
    let named = &keys[..keys_named(keys, cols)];
    named.iter().position(|(key, does)| {
        let (key, does) = key_as_written(key, does);
        end += (term::columns(&key) + term::columns(&does)) as u32;
        x < end
    })
}

/// The mark that stands before what is playing, in the playlist and in the bar: whether
/// it sounds, is held, or is a track on the net whose sound is still being found. A pause
/// is said first: it is what the one at the keys did, and what a key will undo.
fn playing_mark(paused: bool, waiting: bool) -> char {
    match (paused, waiting) {
        (true, _) => '‖',
        (false, true) => '…',
        (false, false) => '▶',
    }
}

/// The playlist as it is to be shown.
pub struct List<'a> {
    pub tracks: &'a [PathBuf],
    /// The places in `tracks` of the files to show, when not all of them are.
    pub shown: Option<&'a [usize]>,
    pub tags: &'a Tags,
    /// The place in the list of the file that is playing, and whether it is paused.
    pub playing: Option<usize>,
    pub paused: bool,
    /// The file that is playing is a track on the net whose sound is still being found.
    pub waiting: bool,
    pub scroll: Scroll,
    /// What to say in place of the list when there is nothing in it to show.
    pub empty: &'a [&'a str],
    /// The cover that lies behind the list, if one does. It has been drawn already, and
    /// the list is written over it.
    pub cover: Option<&'a Backdrop>,
}

/// Draw the part of the playlist that is on screen: a line for each file, with its place in
/// the list, its title and its length.
pub fn draw_list(term: &mut Term, frame: &Frame, list: &List) {
    let (first, height) = frame.list;
    let (cols, _) = term.size();
    let lines = list.shown.map_or(list.tracks.len(), <[usize]>::len);
    if lines == 0 {
        draw_centred(term, frame, list.empty, list.cover);
        return;
    }
    let digits = list.tracks.len().to_string().len();
    for row in 0..height {
        let line = list.scroll.top + row as usize;
        let index = match list.shown {
            Some(shown) => shown.get(line).copied(),
            None => Some(line),
        };
        let Some((index, path)) = index.and_then(|index| Some((index, list.tracks.get(index)?)))
        else {
            break;
        };
        let on_cursor = line == list.scroll.cursor;
        let playing = list.playing == Some(index);
        let bad = list.tags.bad(path);
        let (colour, lesser) = match (playing, bad.is_some(), on_cursor) {
            (true, _, _) => (PLAYED, PLAYED),
            (_, true, _) => (BAD, BAD),
            (_, _, true) => (TITLE, DETAIL),
            _ => (DETAIL, DIM),
        };
        let ground = if on_cursor { CURSOR } else { GROUND };
        let mut line = Line::over(term, first + row, ground, list.cover);
        // Why a file cannot be played stands where its length would. It may be long, and
        // the name of the file matters more.
        let right = match (bad, list.tags.duration(path)) {
            (Some(reason), _) => format!("  {} ", term::fit(reason, cols as usize / 2)),
            (None, Some(duration)) => format!("  {} ", clock_text(duration)),
            (None, None) => " ".into(),
        };
        line.right(&right, lesser);
        let mark = match playing {
            true => playing_mark(list.paused, list.waiting),
            false => ' ',
        };
        line.put(&format!(" {mark} {:>digits$}  ", index + 1), lesser);
        line.put(&list.tags.title(path), colour);
    }
}

/// A folder as the browser is to show it.
pub struct Folder<'a> {
    pub entries: &'a [Entry],
    /// What has been marked, here and in other folders.
    pub marked: &'a [PathBuf],
    pub scroll: Scroll,
    /// What to say in place of the folder when there is nothing in it to show.
    pub empty: &'a [&'a str],
}

/// Draw the part of a folder that is on screen: a line for each folder in it and each
/// music file, with a mark before those that have been marked.
pub fn draw_folder(term: &mut Term, frame: &Frame, folder: &Folder) {
    let (first, height) = frame.list;
    if folder.entries.is_empty() {
        draw_centred(term, frame, folder.empty, None);
        return;
    }
    for row in 0..height {
        let index = folder.scroll.top + row as usize;
        let Some(entry) = folder.entries.get(index) else {
            break;
        };
        let on_cursor = index == folder.scroll.cursor;
        let marked = folder.marked.contains(&entry.path);
        let colour = match (marked, entry.folder, on_cursor) {
            (true, _, _) => MARKED,
            (_, true, _) => FOLDER,
            (_, _, true) => TITLE,
            _ => DETAIL,
        };
        let ground = if on_cursor { CURSOR } else { GROUND };
        let mut line = Line::new(term, first + row, ground);
        line.put(if marked { " ● " } else { "   " }, MARKED);
        line.put(&entry.name, colour);
        if entry.folder {
            line.put("/", colour);
        }
    }
}

/// Draw the part of a plain list that is on screen: for each line what it is, and at the
/// right edge what there is to say of it.
pub fn draw_lines(
    term: &mut Term,
    frame: &Frame,
    lines: &[(&str, String)],
    scroll: Scroll,
    empty: &[&str],
) {
    let (first, height) = frame.list;
    if lines.is_empty() {
        draw_centred(term, frame, empty, None);
        return;
    }
    for row in 0..height {
        let index = scroll.top + row as usize;
        let Some((what, said)) = lines.get(index) else {
            break;
        };
        let on_cursor = index == scroll.cursor;
        let (colour, lesser, ground) = if on_cursor {
            (TITLE, DETAIL, CURSOR)
        } else {
            (DETAIL, DIM, GROUND)
        };
        let mut line = Line::new(term, first + row, ground);
        line.right(&format!("  {said} "), lesser);
        line.put("   ", colour);
        line.put(what, colour);
    }
}

/// A line of the screen that lists the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpLine<'a> {
    /// Where the keys under it do what they do.
    Title(&'a str),
    /// A key, and what it does.
    Key(&'a str, &'a str),
    Blank,
}

/// How wide the names of keys are set, in columns, on the screen that lists them.
const KEY_WIDTH: usize = 12;

/// Draw the list of keys from line `top` of it on, its columns side by side.
pub fn draw_help(term: &mut Term, frame: &Frame, columns: &[Vec<HelpLine>], top: usize) {
    let (first, height) = frame.list;
    let (cols, _) = term.size();
    let width = cols / columns.len().max(1) as u32;
    for (column, lines) in columns.iter().enumerate() {
        let x = column as u32 * width;
        let room = width as usize;
        for (row, line) in lines.iter().skip(top).take(height as usize).enumerate() {
            let y = first + row as u32;
            match line {
                HelpLine::Title(place) => {
                    term.text(x, y, &term::fit(&format!(" {place}"), room), PLAYED, GROUND);
                }
                HelpLine::Key(key, does) => {
                    // Padded by hand: an arrow is one column wide and three bytes long.
                    let pad = KEY_WIDTH.saturating_sub(term::columns(key));
                    let key = format!("   {key}{}", " ".repeat(pad));
                    let taken = term.text(x, y, &term::fit(&key, room), TITLE, GROUND);
                    let room = room.saturating_sub(taken as usize + 1);
                    term.text(x + taken, y, &term::fit(does, room), DETAIL, GROUND);
                }
                HelpLine::Blank => {}
            }
        }
    }
}

/// Write `lines` in the middle of where the list goes, over `cover` if one lies there.
fn draw_centred(term: &mut Term, frame: &Frame, lines: &[&str], cover: Option<&Backdrop>) {
    let (first, height) = frame.list;
    let (cols, _) = term.size();
    let lines = &lines[..lines.len().min(height as usize)];
    let top = first + (height - lines.len() as u32) / 2;
    for (row, text) in lines.iter().enumerate() {
        let shown = term::fit(text, cols as usize);
        let x = (cols as usize - term::columns(&shown).min(cols as usize)) / 2;
        let colour = if row == 0 { DETAIL } else { DIM };
        let at = (x as u32, top + row as u32);
        write(term, cover, at, &shown, colour, GROUND);
    }
}

/// What the bar shows.
pub struct Bar<'a> {
    /// What is playing. `None` when nothing is.
    pub title: Option<&'a str>,
    pub paused: bool,
    /// What is playing is a track on the net whose sound is still being found.
    pub waiting: bool,
    /// How far into the file the sound is, in seconds, and how long the file is.
    pub position: f64,
    pub duration: Option<f64>,
    /// What comes after the time: the volume and the like.
    pub details: &'a str,
}

/// Draw the bar on the last two lines: a line showing how far through the file the sound is,
/// and under it the title and the details.
pub fn draw_bar(term: &mut Term, panel: PanelId, bar: &Bar) {
    let (cols, rows) = term.size();
    if rows < 2 {
        term.hide_panel(panel);
        return;
    }
    term.place_panel(panel, 0, rows - 2, cols, 2);

    let played = bar.duration.map_or(0.0, |duration| bar.position / duration);
    let played = ((played * f64::from(cols)).round() as usize).min(cols as usize);
    term.panel_text(panel, 0, 0, &"━".repeat(played), PLAYED);
    let to_play = cols as usize - played;
    term.panel_text(panel, played as u32, 0, &"─".repeat(to_play), DIM);

    let mut details = String::from("   ");
    if bar.title.is_some() {
        details += &clock_text(bar.position);
        if let Some(duration) = bar.duration {
            details += &format!(" / {}", clock_text(duration));
        }
        details += "   ";
    }
    details += bar.details;
    details.push(' ');
    let details = term::fit(&details, cols as usize);
    let width = term::columns(&details) as u32;
    term.panel_text(panel, cols - width.min(cols), 1, &details, DETAIL);

    let (state, title, colour) = match bar.title {
        Some(title) => (playing_mark(bar.paused, bar.waiting), title, TITLE),
        None => ('■', "nothing is playing", DETAIL),
    };
    // The details are kept whole, and the title gets what is left.
    let room = (cols.saturating_sub(width) as usize).saturating_sub(1);
    let title = term::fit(&format!("{state} {title}"), room);
    term.panel_text(panel, 1, 1, &title, colour);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_of_the_note_line_belongs_to_the_key_written_there() {
        // " enter play   space pause   m mark  " with the columns counted from nought. No
        // arrows here: how wide libc takes one to be depends on the locale, and a test
        // runs in none.
        let keys = [("enter", "play"), ("space", "pause"), ("m", "mark")];
        assert_eq!(key_at(&keys, 0, 80), Some(0));
        assert_eq!(
            key_at(&keys, 12, 80),
            Some(0),
            "the gap after a key is its own"
        );
        assert_eq!(key_at(&keys, 13, 80), Some(1));
        assert_eq!(key_at(&keys, 26, 80), Some(1));
        assert_eq!(key_at(&keys, 27, 80), Some(2));
        assert_eq!(key_at(&keys, 35, 80), Some(2));
        assert_eq!(key_at(&keys, 36, 80), None);
        assert_eq!(key_at(&[], 0, 80), None);
        // A key that is not named, for want of room, is not there to be clicked.
        assert_eq!(key_at(&keys, 27, 33), None);
        assert_eq!(key_at(&keys, 26, 33), Some(1));
        assert_eq!(key_at(&keys, 0, 5), None);
    }

    #[test]
    fn a_key_is_named_on_the_note_line_whole_or_not_at_all() {
        // " enter play   space pause   m mark  ": the three end at columns 11, 25 and 34,
        // each without the gap after it.
        let keys = [("enter", "play"), ("space", "pause"), ("m", "mark")];
        assert_eq!(keys_named(&keys, 200), 3);
        assert_eq!(
            keys_named(&keys, 34),
            3,
            "the gap after the last needs no room"
        );
        assert_eq!(keys_named(&keys, 33), 2);
        assert_eq!(keys_named(&keys, 25), 2);
        assert_eq!(keys_named(&keys, 24), 1);
        assert_eq!(keys_named(&keys, 11), 1);
        assert_eq!(keys_named(&keys, 10), 0);
        assert_eq!(keys_named(&keys, 0), 0);
        assert_eq!(keys_named(&[], 80), 0);
        // One that does not fit ends the row, though a shorter one after it would.
        let keys = [("enter", "play the file under the cursor"), ("m", "mark")];
        assert_eq!(keys_named(&keys, 20), 0);
    }

    #[test]
    fn a_cover_gives_the_ground_its_light_and_the_line_of_the_cursor_half_of_it() {
        // Behind a title, the ground is as bright as the cover makes it.
        assert_eq!(lit(GROUND, [40, 30, 20]), [40, 30, 20]);
        assert_eq!(lit(GROUND, [0; 3]), GROUND);
        // The line of the cursor has a colour of its own, and takes half the light on
        // top of it, so that what is written on it can still be read.
        let [red, green, blue] = CURSOR;
        assert_eq!(lit(CURSOR, [40, 30, 20]), [red + 20, green + 15, blue + 10]);
        assert_eq!(lit(CURSOR, [0; 3]), CURSOR);
        // More light than there is room for is cut off.
        assert_eq!(lit([200, 0, 250], [255, 0, 20]), [255, 0, 255]);
    }

    #[test]
    fn what_plays_is_marked_as_sounding_held_or_still_being_found() {
        assert_eq!(playing_mark(false, false), '▶');
        assert_eq!(playing_mark(true, false), '‖');
        assert_eq!(playing_mark(false, true), '…');
        assert_eq!(playing_mark(true, true), '‖');
    }

    #[test]
    fn times_read_as_minutes_and_seconds() {
        assert_eq!(clock_text(0.0), "0:00");
        assert_eq!(clock_text(65.9), "1:05");
        assert_eq!(clock_text(600.0), "10:00");
        assert_eq!(clock_text(3725.0), "1:02:05");
        assert_eq!(clock_text(-3.0), "0:00");
    }

    #[test]
    fn a_full_terminal_has_a_heading_a_list_a_note_and_the_bar() {
        let frame = Frame::of(50);
        assert_eq!(
            frame,
            Frame {
                heading: Some(0),
                list: (2, 45),
                note: Some(47),
                bar: true
            }
        );
    }

    #[test]
    fn a_small_terminal_gives_the_list_what_room_there_is() {
        // The heading goes first.
        let frame = Frame::of(7);
        assert_eq!(frame.heading, None);
        assert_eq!((frame.list, frame.note, frame.bar), ((0, 4), Some(4), true));
        // Then the note.
        let frame = Frame::of(4);
        assert_eq!((frame.list, frame.note, frame.bar), ((0, 2), None, true));
        // Then the bar.
        let frame = Frame::of(2);
        assert_eq!((frame.list, frame.note, frame.bar), ((0, 2), None, false));
        let frame = Frame::of(0);
        assert_eq!((frame.list, frame.note, frame.bar), ((0, 0), None, false));
    }

    #[test]
    fn no_two_parts_of_the_screen_share_a_line() {
        for rows in 0..60 {
            let frame = Frame::of(rows);
            let mut used = vec![0; rows as usize];
            if let Some(heading) = frame.heading {
                used[heading as usize] += 1;
                used[heading as usize + 1] += 1;
            }
            for line in frame.list.0..frame.list.0 + frame.list.1 {
                used[line as usize] += 1;
            }
            if let Some(note) = frame.note {
                used[note as usize] += 1;
            }
            if frame.bar {
                used[rows as usize - 2] += 1;
                used[rows as usize - 1] += 1;
            }
            assert!(
                used.iter().all(|&times| times == 1),
                "{rows} lines: {used:?}"
            );
        }
    }
}
