//! The music player: a playlist, the sound of the file that is playing, and a visual that
//! moves to the sound when one is asked for.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::analysis::Analyzer;
use crate::audio::{Audio, Failure};
use crate::browser::Browser;
use crate::canvas::Canvas;
use crate::clock::Clock;
use crate::cover::{Backdrop, Covers, Laid, Room};
use crate::effects::{self, Scene};
use crate::library::{self, Places, Saved};
use crate::media;
use crate::net::{self, Address, Kind, Listed, Net};
use crate::playlist::{self, Here, Playlist, Scroll, Stepped};
use crate::tags::{self, Tag, Tags};
use crate::term::{Blitter, Button, Key, Mouse, MouseDid, PanelId, Term};
use crate::views::{self, Bar, Frame, HelpLine, Note};
use crate::{DEFAULT_CELL_PX, IDLE_POLL, NAME, Options, Result};

/// Pictures drawn each second, unless `--fps` asks for fewer.
const DEFAULT_FPS: f64 = 60.0;

/// How far an arrow key moves through the file, in seconds, and how far it moves the volume,
/// in percent.
const SEEK_STEP: f64 = 5.0;
const VOLUME_STEP: u8 = 5;

/// Going back from further into a file than this many seconds restarts the file. From nearer
/// its start, it goes to the file before.
const RESTART_AFTER: f64 = 3.0;

/// How long the bar at the bottom stays up over a visual after a key or a new file.
const BAR_LINGER: Duration = Duration::from_secs(4);

/// How long word of what has just happened stays on the note line.
const NEWS_LINGER: Duration = Duration::from_secs(5);

/// How often the playlist is drawn again while a file plays, so that the time moves on.
const LIST_PERIOD: Duration = Duration::from_millis(100);

/// The most files that the report at the end names as skipped. The rest are counted.
const SKIPS_NAMED: usize = 12;

/// What every key does, by where it does it: for the screen that lists the keys, and for
/// the help on the command line.
pub const KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "Anywhere",
        &[
            ("space", "start and stop the sound"),
            ("n  p", "next file, previous file"),
            ("← →", "seek back and forward"),
            ("-  +", "volume down, up"),
            ("s", "shuffle, and the playlist's own order again"),
            (
                "l",
                "loop the playlist, then the file playing, then neither",
            ),
            ("tab", "show a visual, and the playlist again"),
            ("?", "list these keys"),
            ("q", "quit"),
        ],
    ),
    (
        "In the playlist",
        &[
            ("↑ ↓  j k", "move, and go round at the top and the bottom"),
            ("", "page up and down stop there; home and end go there"),
            ("enter", "play the file under the cursor"),
            ("a", "add music from the folders on disk"),
            ("u", "add a video or a playlist of YouTube by its address"),
            ("d", "remove the file under the cursor"),
            ("J  K", "move it down, up"),
            ("z  Z", "take back a change to the playlist, make it again"),
            ("/", "show only files with what is typed in title or path"),
            ("esc", "end the filter"),
            ("w", "save the playlist under a name"),
            ("o", "open a saved playlist"),
        ],
    ),
    (
        "Adding music",
        &[
            ("↑ ↓", "move, as in the playlist"),
            ("→", "go into a folder, or mark a file"),
            ("←", "go back out of the folder"),
            ("m", "mark a file, or a folder with all that is in it"),
            ("enter", "add what is marked, or else what the cursor is on"),
            ("esc", "leave without adding"),
        ],
    ),
    (
        "In a visual",
        &[
            ("v", "next visual"),
            ("a", "let the visual change by itself"),
            ("↑ ↓", "volume up, down"),
            ("i", "keep the bar with the title up"),
            ("f", "show the frame rate"),
            ("esc", "back to the playlist"),
        ],
    ),
    (
        "With the mouse",
        &[
            ("click", "play a file, open a playlist"),
            ("", "go into a folder, mark a file there"),
            ("", "on the line of the bar: go to that place in the file"),
            ("", "on the title in the bar: stop and start the sound"),
            ("", "on a visual: the next visual"),
            ("", "on a key named on the bottom line: what that key does"),
            ("drag", "a file of the playlist: move it to another place"),
            (
                "right button",
                "go back: out of a folder, a list or a visual",
            ),
            ("wheel", "move through a list"),
            ("", "the volume, over the bar and over a visual"),
            ("shift", "held, leaves the mouse to the terminal"),
        ],
    ),
];

/// The narrowest terminal that shows the keys in two columns side by side: twice the
/// longest line of them.
const TWO_COLUMNS_FROM: u32 = 140;

/// What the keys do while the playlist is showing, for the note line: the ones wanted
/// most, since the line is short. The rest are a key away.
const LIST_KEYS: &[(&str, &str)] = &[
    ("enter", "play"),
    ("space", "pause"),
    ("a", "add"),
    ("u", "url"),
    ("/", "filter"),
    ("?", "keys"),
    ("tab", "visual"),
    ("q", "quit"),
    ("w", "save"),
    ("o", "open"),
    ("s", "shuffle"),
    ("l", "loop"),
    ("z", "undo"),
];

/// What the keys do while the list of keys is up.
const HELP_KEYS: &[(&str, &str)] = &[("any key", "back")];

/// What the keys do while the saved playlists are up.
const PICKER_KEYS: &[(&str, &str)] = &[("↑ ↓", "move"), ("enter", "open"), ("esc", "leave")];

/// What to say where the saved playlists would be when there are none.
const NOTHING_SAVED: &[&str] = &[
    "No playlist has been saved yet.",
    "w saves the playlist under a name.",
];

/// What the keys do while the playlist is showing with a filter on it.
const FILTERED_KEYS: &[(&str, &str)] = &[
    ("esc", "end the filter"),
    ("enter", "play"),
    ("space", "pause"),
    ("d", "remove"),
    ("/", "change the filter"),
    ("tab", "visual"),
    ("q", "quit"),
    ("z", "undo"),
];

/// What the keys do while the browser is up.
const BROWSER_KEYS: &[(&str, &str)] = &[
    ("↑ ↓", "move"),
    ("→", "open, mark"),
    ("←", "back"),
    ("m", "mark"),
    ("enter", "add"),
    ("esc", "leave"),
];

/// What to say where the playlist would be when there is nothing in it.
const EMPTY_LIST: &[&str] = &[
    "The playlist is empty.",
    "Enter brings up the folders on disk, to add music from.",
    "u takes the address of a video or a playlist of YouTube.",
];

/// What to say where the playlist would be when there is nothing in it yet, and a
/// playlist on the net is being read that will put something there.
const LIST_COMING: &[&str] = &[
    "A playlist of YouTube is being read.",
    "What is in it comes in here as YouTube lists it.",
];

/// What the note line says of an address that has not been typed yet.
const ADDRESS_WANTED: &str = "of a video or a playlist of YouTube";

/// What to say where the playlist would be when no file in it passes the filter.
const NOTHING_PASSES: &[&str] = &[
    "No file in the playlist has all of that in its title or its path.",
    "Escape ends the filter.",
];

/// What to say in the browser for a folder with nothing in it to show.
const EMPTY_FOLDER: &[&str] = &[
    "There is no music in this folder, and no folder to go into.",
    "The left arrow goes back out of it.",
];

/// How far past the sound being heard the analysis looks, in seconds. A spectrum is taken
/// from a stretch of sound and tells most about the middle of it, and a picture takes a
/// moment to reach the screen. Looking ahead makes up for both, and it can be done because
/// the device is handed sound a little before it plays it.
const LOOKAHEAD: f64 = 0.03;

/// The longest step in time an effect is asked to take, in seconds, whatever held things up.
const MAX_STEP: f32 = 0.1;

/// How often the frame rate on screen is worked out anew.
const PACE_PERIOD: Duration = Duration::from_millis(500);

/// How long a visual is shown before the next when they change by themselves and no time
/// was asked for, in seconds. And how long a change that has come due is held back for a
/// beat to land on.
const AUTO_EVERY: f32 = 20.0;
const AUTO_WAIT: f32 = 2.0;

/// How many lines a list moves for one step of the wheel.
const WHEEL_LINES: isize = 3;

/// The least time between two starts of the sound while the mouse drags the place in the
/// file along. Every one of them starts a decoder.
const SCRUB_PERIOD: Duration = Duration::from_millis(120);

/// How long a file that the mouse holds at an edge of the playlist takes to go one line
/// further that way.
const PULL_PERIOD: Duration = Duration::from_millis(80);

/// How long after the window of the terminal has come to the front a click is taken for
/// the one that brought it there. A terminal reports the two in one go.
const FRONT_CLICK: Duration = Duration::from_millis(150);

/// How long before the end of a file the one that follows it is lined up, in seconds, so
/// that the two play with no gap between them. A decoder needs a tenth of a second to
/// deliver its first sound. The rest is to spare, for a disk that has to wake up first.
const LINE_UP_AHEAD: f64 = 5.0;

/// How many tracks on the net may fail one after another, with nothing between them that
/// played, before the player stops instead of going on to the next. A net that is down, or
/// a site that has had enough of being asked, would otherwise be asked about every track
/// of a long playlist in a row, and each would be marked as one that cannot be played.
const LOST_IN_A_ROW: usize = 3;

/// How often a track on the net is started again with its stream asked for anew, when the
/// one it had gives no sound or gives out before the end.
const TRIES: u8 = 2;

/// How much of a track on the net may be missing at its end before the track is taken to
/// have been cut off, in seconds. What a site says of the length of a track is not right
/// to the second.
const CUT_SHORT: f64 = 5.0;

/// How long a track on the net has to play, in seconds, for a stream that gives out
/// after that to count as the first one to again.
const STEADY: f64 = 30.0;

#[cfg(test)]
thread_local! {
    /// Review harness: every file the mark in the playlist went to, in order.
    static REVIEW_MARKS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A file that is loaded, or about to be.
struct Loaded {
    path: PathBuf,
    title: String,
    duration: Option<f64>,
    /// What there is to know of it as a track on the net, if it is one and no file.
    far: Option<Far>,
}

impl Loaded {
    /// What is at `path`, with what is known of it so far.
    fn new(path: &Path, title: String, duration: Option<f64>) -> Self {
        Self {
            path: path.to_path_buf(),
            title,
            duration,
            far: net::address_of(path).map(|address| Far {
                address,
                settled: false,
                live: false,
                again: 0,
            }),
        }
    }
}

/// A track on the net that is loaded.
struct Far {
    address: Address,
    /// Its title and its length are what the site says they are. Until then they are what
    /// a playlist said of it, or its address and no length.
    settled: bool,
    /// It is sent as it happens: it has no end, and no other place in it to go to.
    live: bool,
    /// How often it has been started again since it last played steadily.
    again: u8,
}

/// The file that is to follow the loaded one with no gap between them.
enum LinedUp {
    /// None yet.
    Nothing,
    /// This one. It is being decoded already.
    File(Loaded),
    /// None, and none will be for as long as this file is loaded: lining one up failed.
    /// What comes next starts once this file has ended, the way it would have anyway.
    GivenUp,
}

/// What plays a file: the sound output, the clock that follows it, and the analysis of what
/// is heard.
struct Deck {
    audio: Audio,
    clock: Clock,
    analyzer: Analyzer,
    paused: bool,
    volume: u8,
    loaded: Option<Loaded>,
    lined_up: LinedUp,
    /// Where in the loaded file the sound that is playing was started, in seconds: at
    /// nought, or further in after a seek.
    began_at: f64,
}

impl Deck {
    /// Start the file at `path` at `at` seconds, in place of what was playing.
    fn load(&mut self, path: &Path, title: String, duration: Option<f64>, at: f64) -> Result<()> {
        // Whether or not the file starts, what was lined up is let go of.
        self.lined_up = LinedUp::Nothing;
        self.audio.play(path, at)?;
        self.clock.seek(at);
        self.analyzer.reset();
        self.began_at = at;
        self.loaded = Some(Loaded::new(path, title, duration));
        Ok(())
    }

    /// Whether the loaded file is a track on the net of which nothing has reached the
    /// sound device yet: where its sound is has still to be found, or the first of it is
    /// on its way. That takes seconds, where a file takes no time worth the name.
    fn waiting(&self) -> bool {
        let far = |loaded: &Loaded| loaded.far.is_some();
        self.loaded.as_ref().is_some_and(far) && !self.audio.begun()
    }

    /// Stop the sound and forget the file. A pause ends with it: there is nothing to hold.
    fn unload(&mut self) {
        self.audio.stop();
        self.analyzer.reset();
        self.loaded = None;
        self.lined_up = LinedUp::Nothing;
        self.set_paused(false);
    }

    /// Where in the file the sound is, in seconds.
    fn position(&self) -> f64 {
        let Some(loaded) = &self.loaded else {
            return 0.0;
        };
        // Until the first of a track on the net is heard, the clock runs with nothing to
        // keep it, and the track stands where it was started.
        if self.waiting() {
            return self.began_at;
        }
        let position = self.clock.now().unwrap_or(0.0).max(0.0);
        loaded.duration.map_or(position, |end| position.min(end))
    }

    fn seek_by(&mut self, seconds: f64) {
        self.seek_to(self.position() + seconds);
    }

    /// Go to `to` seconds into the loaded file, or as near as there is sound.
    fn seek_to(&mut self, to: f64) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        // What is sent as it happens has no other place in it than where it is now.
        if loaded.far.as_ref().is_some_and(|far| far.live) {
            return;
        }
        // Not into the very end of the file: that would be the next file, by a slow route.
        let last = loaded
            .duration
            .map_or(f64::INFINITY, |end| (end - 1.0).max(0.0));
        self.start_again(to.clamp(0.0, last));
    }

    /// Start the sound of the loaded file afresh at `at` seconds.
    fn start_again(&mut self, at: f64) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        // What was lined up behind it is let go of with the sound.
        self.lined_up = LinedUp::Nothing;
        if self.audio.play(&loaded.path, at).is_ok() {
            self.clock.seek(at);
            self.analyzer.reset();
            self.began_at = at;
        }
    }

    /// Whether it is time to line up the file that follows the loaded one: none is, this
    /// one has begun to sound, and its end is near. For a file that does not say how long
    /// it is, or says it wrong, the end is near once its decoder is done.
    fn wants_next(&self) -> bool {
        let (LinedUp::Nothing, Some(loaded)) = (&self.lined_up, &self.loaded) else {
            return false;
        };
        let near = |end: f64| end - self.position() <= LINE_UP_AHEAD;
        self.audio.begun() && (loaded.duration.is_some_and(near) || self.audio.decoded_all())
    }

    /// Line the file at `path` up to follow the loaded one with no gap between them.
    fn line_up(&mut self, path: &Path, title: String, duration: Option<f64>) {
        self.lined_up = match self.audio.play_next(path) {
            Ok(()) => LinedUp::File(Loaded::new(path, title, duration)),
            Err(_) => LinedUp::GivenUp,
        };
    }

    /// Let go of the file that was lined up. Returns `false` when it is too late for that:
    /// the sound device has the first of it already.
    fn drop_lined_up(&mut self) -> bool {
        if !self.audio.drop_next() {
            return false;
        }
        self.lined_up = LinedUp::Nothing;
        true
    }

    /// Whether what is heard has gone over to the file that was lined up. It says so once,
    /// and from then on that is the file loaded. Nothing stops for it: the sound runs
    /// through, the clock goes on from the start of the new file, and the analysis keeps
    /// what it has heard.
    fn gone_over(&mut self) -> bool {
        if !self.audio.gone_over(&mut self.clock) {
            return false;
        }
        match std::mem::replace(&mut self.lined_up, LinedUp::Nothing) {
            LinedUp::File(next) => {
                self.loaded = Some(next);
                self.began_at = 0.0;
                true
            }
            _ => false,
        }
    }

    fn set_paused(&mut self, paused: bool) {
        if paused == self.paused {
            return;
        }
        self.paused = paused;
        self.audio.set_paused(paused);
        if paused {
            self.clock.pause();
        } else {
            self.clock.resume();
        }
    }

    fn change_volume(&mut self, up: bool) {
        self.volume = if up {
            (self.volume + VOLUME_STEP).min(100)
        } else {
            self.volume.saturating_sub(VOLUME_STEP)
        };
        self.audio.set_volume(self.volume);
    }

    /// What the bar says of the file that is loaded. `details` come after the time.
    fn bar<'a>(&'a self, details: &'a str) -> Bar<'a> {
        Bar {
            title: self.loaded.as_ref().map(|loaded| loaded.title.as_str()),
            paused: self.paused,
            waiting: self.waiting(),
            position: self.position(),
            duration: self.loaded.as_ref().and_then(|loaded| loaded.duration),
            details,
        }
    }
}

/// The playlist, and what plays the files in it.
struct Player {
    deck: Deck,
    list: Playlist,
    tags: Tags,
    /// What is known of the tracks on the net, and the way to find out more.
    net: Arc<Net>,
    /// How many tracks on the net have failed one after another, with nothing between
    /// them that played.
    lost: usize,
    /// The playlists on the net that are being read, each on a thread of its own.
    reading: Vec<Reading>,
    /// Playlists on the net that were still being read when the addition they came in by
    /// was taken back. Made again, it reads them on from where they had got to.
    held: Vec<Asked>,
    /// What was typed to show only some of the playlist. Empty when all of it shows.
    filter: String,
    /// The places in the playlist of the files that pass the filter, in order. `None`
    /// while there is no filter, and every file shows.
    shown: Option<Vec<usize>>,
    /// Where the cursor is in the playlist, counted in the lines that show.
    scroll: Scroll,
    /// Lines of the playlist that fit on screen, as of the last time it was drawn.
    page: usize,
    /// The files that have begun to play at some time.
    heard: HashSet<PathBuf>,
    /// Files that would not play.
    skipped: usize,
    /// What went wrong, for the report at the end.
    notes: Vec<String>,
    /// What has just happened, to show until the time given.
    news: Option<(String, Instant)>,
    /// Something on screen is out of date: another file plays, or none does.
    changed: bool,
    /// A visual fills the terminal, in place of the playlist.
    visual: bool,
    /// What lies over the playlist and takes the keys, if anything does.
    over: Over,
    /// The list of keys is up, over everything else, scrolled this far. Whatever was up
    /// when it was asked for is still there when it goes.
    help: Option<usize>,
    places: Places,
    /// It has been noted that the folder of the browser could not be remembered.
    forgetful: bool,
    /// The line of a list that the left button of the mouse is held on.
    grab: Option<Grab>,
    /// The mouse holds the place in the file, on the line of the bar.
    scrub: Option<Scrub>,
    /// When the window of the terminal came to the front, until the next click has been
    /// looked at. A terminal that does not tell leaves this empty.
    front_since: Option<Instant>,
    /// The files play in the order of the playlist's shuffle, and not in its own.
    shuffle: bool,
    /// What plays again once it is over.
    looping: Looping,
}

/// What plays again once it is over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Looping {
    /// Nothing: the playing stops at the end of the playlist.
    #[default]
    Off,
    /// The whole playlist: after the last file comes the first again.
    All,
    /// The file playing, over and over. `n` and `p` still go on to the others.
    One,
}

impl Looping {
    /// What the key that loops goes on to from this: the whole playlist, then the file
    /// playing, then nothing again.
    fn after(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }

    /// What the bar says of it, if anything.
    fn shown(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::All => Some("loop all"),
            Self::One => Some("loop one"),
        }
    }
}

/// The place in the file held by the mouse: the left button went down on the line of the
/// bar that shows how far the file has played, and has not come up.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Scrub {
    /// Where in the file the mouse has moved to since the sound last went anywhere, in
    /// seconds.
    wanted: Option<f64>,
    /// When the sound last went to a place, and where that was.
    sought: Instant,
    at: Option<f64>,
}

/// The two lines of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarLine {
    /// The line that shows how far the file has played.
    Played,
    /// The line with the title, the time and the volume.
    Title,
}

/// A line of a list that the left button of the mouse went down on. A click is the button
/// coming up again on that line. In the playlist the file on the line is held meanwhile,
/// and goes along when the mouse moves to another line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Grab {
    /// What was showing, and the line of it, counted from the top of the list.
    at: At,
    line: usize,
    /// The mouse has been over another line since: this is no click any more.
    moved: bool,
    /// The mouse is at an edge of the playlist with a file held, which pulls the file on
    /// that way a line at a time, and the list after it.
    pull: Option<Pull>,
}

/// Which way a file is pulled at an edge of the playlist, and when it last went a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pull {
    down: bool,
    last: Instant,
}

impl Pull {
    /// A pull that way. One that was under way the same way keeps its time: the mouse
    /// moving about at the edge must not hold it up. A new one is due at once.
    fn begun(down: bool, under_way: Option<Pull>) -> Self {
        match under_way {
            Some(pull) if pull.down == down => pull,
            _ => {
                let now = Instant::now();
                let last = now.checked_sub(PULL_PERIOD).unwrap_or(now);
                Self { down, last }
            }
        }
    }
}

impl Player {
    /// A player with `tracks` in its playlist, which is the one in `saved` if it was read
    /// from a file. Nothing plays yet.
    fn new(
        deck: Deck,
        mut tags: Tags,
        net: Arc<Net>,
        places: Places,
        tracks: Vec<PathBuf>,
        saved: Option<Saved>,
        notes: Vec<String>,
    ) -> Self {
        tags.want(tracks.iter().map(PathBuf::as_path));
        Self {
            deck,
            list: Playlist::new(tracks, saved),
            tags,
            net,
            lost: 0,
            reading: Vec::new(),
            held: Vec::new(),
            filter: String::new(),
            shown: None,
            scroll: Scroll::default(),
            page: 0,
            heard: HashSet::new(),
            skipped: 0,
            notes,
            news: None,
            changed: true,
            visual: false,
            over: Over::Nothing,
            help: None,
            places,
            forgetful: false,
            grab: None,
            scrub: None,
            front_since: None,
            shuffle: false,
            looping: Looping::Off,
        }
    }

    /// What fills the terminal and takes the keys.
    fn at(&self) -> At {
        if self.help.is_some() {
            return At::Help;
        }
        match (&self.over, self.visual) {
            (Over::Browser(_), _) => At::Browser,
            (Over::Filter, _) => At::Filter,
            (Over::Save(_), _) => At::Save,
            (Over::Address(_), _) => At::Address,
            (Over::Picker(_), _) => At::Picker,
            (Over::Nothing, true) => At::Visual,
            (Over::Nothing, false) => At::List,
        }
    }

    /// Hand a key to the list of keys. Returns `false` if it is not up. While it is, the
    /// keys that move through a list move through it, and any other key puts it away and
    /// does nothing else, whatever it does elsewhere.
    fn help_key(&mut self, key: Key) -> bool {
        let Some(top) = &mut self.help else {
            return false;
        };
        // How far down it can go is known only where it is drawn, which brings this back
        // to the last line that shows anything. Until then it must not run over.
        match key {
            Key::Up | Key::Char('k') => *top = top.saturating_sub(1),
            Key::Down | Key::Char('j') => *top = top.saturating_add(1),
            Key::PageUp => *top = top.saturating_sub(self.page),
            Key::PageDown => *top = top.saturating_add(self.page),
            Key::Home | Key::Char('g') => *top = 0,
            Key::End | Key::Char('G') => *top = usize::MAX,
            _ => self.help = None,
        }
        self.changed = true;
        true
    }

    /// Bring up the browser, in the folder it was last in.
    fn open_browser(&mut self) {
        self.over = Over::Browser(Browser::open(&self.places.browse_from()));
        self.changed = true;
    }

    /// Put the browser away, and note the folder it was in for the next time.
    fn close_browser(&mut self) {
        let Over::Browser(browser) = std::mem::replace(&mut self.over, Over::Nothing) else {
            return;
        };
        self.changed = true;
        if let Err(e) = self.places.note_folder(browser.folder())
            && !self.forgetful
        {
            // Said once, at the end: it is no more than a convenience lost.
            self.forgetful = true;
            self.notes
                .push(format!("the folder last looked in could not be noted: {e}"));
        }
    }

    /// Hand a key to the browser. Returns `false` if the browser is not up, or the key is
    /// not one of its own: the space bar stops the sound here as it does anywhere.
    fn browser_key(&mut self, key: Key) -> bool {
        let page = self.page as isize;
        let Over::Browser(browser) = &mut self.over else {
            return false;
        };
        match key {
            Key::Up | Key::Char('k') => browser.step_round(false),
            Key::Down | Key::Char('j') => browser.step_round(true),
            Key::PageUp => browser.step(-page),
            Key::PageDown => browser.step(page),
            Key::Home | Key::Char('g') => browser.step(isize::MIN),
            Key::End | Key::Char('G') => browser.step(isize::MAX),
            Key::Right | Key::Char('l') => browser.forward(),
            Key::Left | Key::Char('h') => browser.back(),
            Key::Char('m') => browser.mark(),
            Key::Enter => self.add_chosen(),
            Key::Escape => self.close_browser(),
            // Tab would show a visual and leave the browser up behind it.
            Key::Tab => {}
            _ => return false,
        }
        self.changed = true;
        true
    }

    /// Add what is chosen in the browser to the playlist, and put the browser away. With
    /// nothing found to add, the browser stays up for another try.
    fn add_chosen(&mut self) {
        let Over::Browser(browser) = &self.over else {
            return;
        };
        let chosen = browser.chosen();
        // What the folders hold is files and folders, and no address of anything.
        let library::Gathered {
            tracks: files,
            mut said,
            known,
            lists: _,
        } = library::expand(&chosen, &media::no_sound_in);
        self.note_said(known);
        if files.is_empty() {
            // Said with the folder as the heading shows it: there is more room that way.
            let nothing = match chosen.as_slice() {
                [] => "there is nothing here to add".into(),
                [one] => format!("there is no music in {}", self.places.shown(one)),
                _ => "there is no music in what is marked".into(),
            };
            self.say(nothing);
            return;
        }
        said.insert(0, format!("added {}", count_of(files.len(), "file")));
        self.close_browser();
        self.add(files);
        self.say(said.join("; "));
    }

    /// Take in what playlists said of the tracks on the net that they name: what each is
    /// called, and how long it is. That stands until the site itself is asked, which it is
    /// when a track is played.
    fn note_said(&mut self, said: Vec<library::Said>) {
        for (path, title, duration) in said {
            let title = Some(title);
            self.tags.seed(&path, Tag::Sound { title, duration });
        }
    }

    /// Put `files` at the end of the playlist, as an addition that can be taken back, with
    /// the cursor on the first of them. If nothing is playing, the first of them that will
    /// play starts. A filter ends: what was added is to be seen.
    fn add(&mut self, files: Vec<PathBuf>) {
        let addition = self.list.addition();
        self.add_to(addition, files);
    }

    /// Put `files` at the end of the playlist as part of the addition numbered `addition`,
    /// as `add` puts them.
    fn add_to(&mut self, addition: u64, files: Vec<PathBuf>) {
        self.tags.want(files.iter().map(PathBuf::as_path));
        self.filter.clear();
        self.shown = None;
        let first = self.list.add_to(addition, files);
        self.scroll.cursor = first;
        if self.deck.loaded.is_none() {
            self.begin(first, 0.0);
        }
        self.changed = true;
    }

    /// How many lines the playlist has on screen: one for each file, or with a filter on
    /// one for each file that passes it.
    fn rows(&self) -> usize {
        self.shown.as_ref().map_or(self.list.len(), Vec::len)
    }

    /// The place in the playlist of the file on line `row`.
    fn track_at(&self, row: usize) -> Option<usize> {
        match &self.shown {
            Some(shown) => shown.get(row).copied(),
            None => (row < self.list.len()).then_some(row),
        }
    }

    /// The line that the file at place `track` of the playlist is on, if it shows.
    fn row_of(&self, track: usize) -> Option<usize> {
        match &self.shown {
            Some(shown) => shown.binary_search(&track).ok(),
            None => (track < self.list.len()).then_some(track),
        }
    }

    /// The place in the playlist of the file under the cursor.
    fn under_cursor(&self) -> Option<usize> {
        self.track_at(self.scroll.cursor)
    }

    /// Work out which files pass the filter as it stands.
    fn sift(&mut self) {
        let words = playlist::filter_words(&self.filter);
        self.shown = (!words.is_empty()).then(|| {
            let tracks = self.list.tracks().iter().enumerate();
            let passing =
                tracks.filter(|(_, path)| playlist::matches(&words, &self.tags.title(path), path));
            passing.map(|(place, _)| place).collect()
        });
        self.changed = true;
    }

    /// Work out which files pass the filter after something other than the filter has
    /// changed, and keep the cursor on the file it was on. If that file no longer shows,
    /// the cursor goes to the next one that does.
    fn sift_in_place(&mut self) {
        let on = self.under_cursor();
        self.sift();
        self.cursor_to(on.unwrap_or(0));
    }

    /// Put the cursor on the file at place `track`, or where the filter hides it, on the
    /// next one that shows. Past the end of what shows, it is on the last line.
    fn cursor_to(&mut self, track: usize) {
        self.scroll.cursor = match &self.shown {
            Some(shown) => shown.partition_point(|&place| place < track),
            None => track,
        };
        self.scroll.cursor = self.scroll.cursor.min(self.rows().saturating_sub(1));
    }

    /// End the filter, and show the whole playlist again with the cursor where it was.
    fn end_filter(&mut self) {
        self.over = Over::Nothing;
        self.filter.clear();
        self.sift_in_place();
    }

    /// Hand a key to the filter that is being typed. Returns `false` if none is. While one
    /// is, every key is its own: `q` is a letter here and the space bar a space.
    fn filter_key(&mut self, key: Key) -> bool {
        if !matches!(self.over, Over::Filter) {
            return false;
        }
        let page = self.page as isize;
        match key {
            // The list narrows with every letter, and the cursor goes to the first file
            // that still shows.
            Key::Char(typed) => {
                self.filter.push(typed);
                self.sift();
                self.scroll = Scroll::default();
            }
            Key::Backspace => {
                self.filter.pop();
                self.sift();
                self.scroll = Scroll::default();
            }
            // The filter stays, and the keys are the playlist's again.
            Key::Enter => self.over = Over::Nothing,
            Key::Escape => self.end_filter(),
            Key::Up => self.step_cursor(false),
            Key::Down => self.step_cursor(true),
            Key::PageUp => self.move_cursor(-page),
            Key::PageDown => self.move_cursor(page),
            _ => {}
        }
        self.changed = true;
        true
    }

    /// Ask for the address of something on the net to add to the playlist.
    fn ask_for_address(&mut self) {
        self.over = Over::Address(String::new());
        self.changed = true;
    }

    /// Hand a key to the address that is being typed. Returns `false` if none is. While
    /// one is, every key is its own. An address is mostly not typed at all: it is put in
    /// by the terminal from what was copied elsewhere, and comes as keys all the same.
    fn address_key(&mut self, key: Key) -> bool {
        let Over::Address(typed) = &mut self.over else {
            return false;
        };
        match key {
            Key::Char(letter) => typed.push(letter),
            Key::Backspace => {
                typed.pop();
            }
            Key::Enter => self.add_typed(),
            Key::Escape => self.over = Over::Nothing,
            _ => {}
        }
        self.changed = true;
        true
    }

    /// What there is to say of the address typed so far: what it leads to, or why it will
    /// not do. More than one can be typed, with spaces between them.
    fn address_hint(&self, typed: &str) -> String {
        match addresses(typed) {
            Err(reason) => reason,
            Ok(found) => match found.as_slice() {
                [] => ADDRESS_WANTED.into(),
                [one] if one.kind == Kind::List => "a playlist of YouTube".into(),
                [_] => "a video of YouTube".into(),
                several => format!("{} addresses of YouTube", several.len()),
            },
        }
    }

    /// Add what the addresses that were typed lead to. A video goes to the end of the
    /// playlist at once, and a playlist is read, which takes a while. With an address
    /// among them that will not do, the typing is left as it is, with the reason beside
    /// it. With nothing typed, nothing is added.
    fn add_typed(&mut self) {
        let Over::Address(typed) = &self.over else {
            return;
        };
        let Ok(found) = addresses(typed) else {
            return;
        };
        self.over = Over::Nothing;
        if found.is_empty() {
            return;
        }
        if let Some(trouble) = self.net.trouble() {
            return self.say(trouble);
        }
        let (lists, tracks): (Vec<Address>, Vec<Address>) = found
            .into_iter()
            .partition(|found| found.kind == Kind::List);
        // All that was typed is one addition, what is read in by and by as well.
        let addition = self.list.addition();
        let mut news = Vec::new();
        if !tracks.is_empty() {
            news.push(format!("added {}", count_of(tracks.len(), "file")));
            self.add_to(addition, tracks.iter().map(Address::as_path).collect());
        }
        match lists.len() {
            0 => {}
            1 => news.push("reading a playlist of YouTube".into()),
            count => news.push(format!("reading {count} playlists of YouTube")),
        }
        for address in lists {
            let asked = Asked {
                address,
                addition,
                had: 0,
            };
            self.read(asked);
        }
        self.say(news.join("; "));
    }

    /// What to say where the playlist would be, when there is nothing in it to show.
    fn says_when_empty(&self) -> &'static [&'static str] {
        if self.shown.is_some() {
            NOTHING_PASSES
        } else if !self.reading.is_empty() {
            LIST_COMING
        } else {
            EMPTY_LIST
        }
    }

    /// Read the playlist on the net at `address`, on a thread of its own, for no addition
    /// that can be taken back: the command line asked for it.
    fn read_list(&mut self, address: Address) {
        self.read(Asked {
            address,
            addition: 0,
            had: 0,
        });
    }

    /// Read a playlist on the net that was asked for, on a thread of its own, past the
    /// tracks of it that came in already. What it holds goes to the end of this playlist as
    /// it comes in: `take_in` sees to that.
    fn read(&mut self, asked: Asked) {
        let (send, came) = mpsc::channel();
        let net = Arc::clone(&self.net);
        let (address, had) = (asked.address.clone(), asked.had);
        thread::spawn(move || {
            let mut passed = 0;
            // If nobody listens any more, the player has ended, or the playlist was taken
            // back, and so does this.
            let read = net.list(&address, &mut |listed| {
                if passed < had {
                    passed += 1;
                } else {
                    let _ = send.send(Came::Track(listed));
                }
            });
            let _ = send.send(Came::Done(read));
        });
        self.reading.push(Reading { came, asked });
    }

    /// Take in what the playlists on the net that are being read have handed over since
    /// the last time. This is done every time round the loop.
    ///
    /// The tracks go to the end of the playlist, and go by what their own playlist called
    /// them. Nothing else moves for them: not the cursor, and not what a filter shows,
    /// except that a track which passes the filter shows. If nothing is playing when the
    /// first of a playlist comes in, it starts.
    fn take_in(&mut self) {
        if self.reading.is_empty() {
            return;
        }
        let mut reading = std::mem::take(&mut self.reading);
        let mut ended = false;
        reading.retain_mut(|reading| {
            let mut tracks = Vec::new();
            let mut done = None;
            loop {
                match reading.came.try_recv() {
                    Ok(Came::Track(listed)) => tracks.push(listed),
                    Ok(Came::Done(read)) => done = Some(read),
                    Err(mpsc::TryRecvError::Empty) => break,
                    // The one that read it fell over.
                    Err(mpsc::TryRecvError::Disconnected) => {
                        done.get_or_insert(Err("it could not be read to its end".into()));
                        break;
                    }
                }
            }
            if !tracks.is_empty() {
                let asked = &mut reading.asked;
                let first = asked.had == 0;
                asked.had += tracks.len();
                self.arrive(tracks, first, asked.addition);
            }
            let Some(read) = done else {
                return true;
            };
            ended = true;
            let news = match read {
                Ok(read) if read.tracks == 0 => "there is nothing to play in that playlist".into(),
                Ok(read) => {
                    let mut news = format!("added {}", count_of(read.tracks, "file"));
                    if let Some(title) = &read.title {
                        news += &format!(" from {title}");
                    }
                    if read.left_out > 0 {
                        news += &format!("; {} that cannot be had left out", read.left_out);
                    }
                    news
                }
                Err(reason) => {
                    let news = format!("a playlist of YouTube could not be read: {reason}");
                    self.notes.push(news.clone());
                    news
                }
            };
            self.say(news);
            false
        });
        // A playlist that was begun on meanwhile is being read too.
        reading.append(&mut self.reading);
        self.reading = reading;
        // One that has come to nothing leaves nothing to take back.
        if ended {
            self.drop_empty();
        }
    }

    /// Put tracks that a playlist on the net handed over at the end of this playlist, as
    /// part of the addition numbered `addition`. If they are the `first` of their playlist
    /// and nothing is loaded, the first of them that will play starts.
    fn arrive(&mut self, tracks: Vec<Listed>, first: bool, addition: u64) {
        let mut paths = Vec::with_capacity(tracks.len());
        for track in tracks {
            let path = track.address.as_path();
            if let Some(title) = track.title {
                let (title, duration) = (Some(title), track.duration);
                self.tags.seed(&path, Tag::Sound { title, duration });
            }
            paths.push(path);
        }
        let at = self.list.add_to(addition, paths);
        if self.shown.is_some() {
            self.sift_in_place();
        }
        if first && self.deck.loaded.is_none() {
            self.begin(at, 0.0);
        }
        self.changed = true;
    }

    /// Ask for the name to save the playlist under, starting from the one it has.
    fn ask_for_name(&mut self) {
        let name = self.list.saved().map(|saved| saved.name.clone());
        self.over = Over::Save(name.unwrap_or_default());
        self.changed = true;
    }

    /// Hand a key to the name that is being typed. Returns `false` if none is. While one
    /// is, every key is its own.
    fn save_key(&mut self, key: Key) -> bool {
        let Over::Save(typed) = &mut self.over else {
            return false;
        };
        match key {
            Key::Char(letter) => typed.push(letter),
            Key::Backspace => {
                typed.pop();
            }
            Key::Enter => self.save(),
            Key::Escape => self.over = Over::Nothing,
            _ => {}
        }
        self.changed = true;
        true
    }

    /// The file a playlist of this name is written to: the file this one came from if the
    /// name is still its own, wherever that is, else one in the folder of saved playlists.
    fn file_for(&self, name: &str) -> Option<PathBuf> {
        match self.list.saved() {
            Some(saved) if saved.name == name => Some(saved.path.clone()),
            _ => self.places.list_file(name),
        }
    }

    /// What there is to say of the name typed so far: why it will not do, or what saving
    /// under it will write.
    fn name_hint(&self, typed: &str) -> String {
        let name = typed.trim();
        if let Some(trouble) = library::name_trouble(name) {
            return trouble.into();
        }
        let own = self.list.saved().is_some_and(|saved| saved.name == name);
        match self.file_for(name) {
            None => "there is nowhere to save it: no home folder is known".into(),
            Some(file) if own => format!("writes {}", self.places.shown(&file)),
            Some(file) if file.exists() => {
                "takes the place of the playlist saved under that name".into()
            }
            Some(file) => {
                let folder = file.parent().unwrap_or(&file);
                format!("a new playlist in {}", self.places.shown(folder))
            }
        }
    }

    /// Save the playlist under the name that was typed. A name that will not do leaves
    /// the typing as it is, with the reason beside it.
    fn save(&mut self) {
        let Over::Save(typed) = &self.over else {
            return;
        };
        let name = typed.trim().to_string();
        if library::name_trouble(&name).is_some() {
            return;
        }
        self.over = Over::Nothing;
        let Some(file) = self.file_for(&name) else {
            self.say("there is nowhere to save it: no home folder is known".into());
            return;
        };
        // What a track on the net is called goes into the file with it, as far as that is
        // known: the address alone tells nobody what it is.
        let titles = |path: &Path| match self.tags.get(path) {
            Some(Tag::Sound {
                title: Some(title),
                duration,
            }) => Some((title.clone(), *duration)),
            _ => None,
        };
        match library::write_list(&file, self.list.tracks(), &titles) {
            Ok(left_out) => {
                let files = self.list.len() - left_out;
                let mut news = format!("saved {name}: {}", count_of(files, "file"));
                if left_out > 0 {
                    // Their names have a line break in them, which the file cannot hold.
                    news += &format!(", {left_out} left out with names that cannot be written");
                }
                self.list.set_saved(Saved { name, path: file });
                self.say(news);
            }
            Err(e) => self.say(format!("{name} could not be saved: {e}")),
        }
    }

    /// Bring up the saved playlists, to open one of them.
    fn open_picker(&mut self) {
        let (lists, trouble) = match self.places.saved() {
            Ok(lists) => (lists, None),
            Err(e) => (Vec::new(), Some(e.to_string())),
        };
        // How many files each holds is worth a look into it: there are never many.
        let counts = lists
            .iter()
            .map(|saved| library::read_list(&saved.path).ok())
            .map(|read| read.map(|read| read.files.len()))
            .collect();
        self.over = Over::Picker(Picker {
            lists,
            counts,
            scroll: Scroll::default(),
            trouble,
        });
        self.changed = true;
    }

    /// Hand a key to the saved playlists. Returns `false` if they are not up, or the key
    /// is not one of theirs.
    fn picker_key(&mut self, key: Key) -> bool {
        let page = self.page as isize;
        let Over::Picker(picker) = &mut self.over else {
            return false;
        };
        let count = picker.lists.len();
        match key {
            Key::Up | Key::Char('k') => picker.scroll.step_round(false, count),
            Key::Down | Key::Char('j') => picker.scroll.step_round(true, count),
            Key::PageUp => picker.scroll.step(-page, count),
            Key::PageDown => picker.scroll.step(page, count),
            Key::Home | Key::Char('g') => picker.scroll.step(isize::MIN, count),
            Key::End | Key::Char('G') => picker.scroll.step(isize::MAX, count),
            Key::Enter => self.open_picked(),
            Key::Escape => self.over = Over::Nothing,
            // Tab would show a visual and leave the playlists up behind it.
            Key::Tab => {}
            _ => return false,
        }
        self.changed = true;
        true
    }

    /// Open the saved playlist under the cursor in place of the one that is showing, and
    /// play it from the top. One that cannot be read leaves everything as it is.
    fn open_picked(&mut self) {
        let Over::Picker(picker) = &self.over else {
            return;
        };
        let Some(saved) = picker.lists.get(picker.scroll.cursor).cloned() else {
            return;
        };
        match library::read_list(&saved.path) {
            Ok(read) => {
                let mut news = format!(
                    "opened {}: {}",
                    saved.name,
                    count_of(read.files.len(), "file")
                );
                if let Some(note) = library::left_out_note(read.left_out) {
                    news += &format!("; {note}");
                }
                self.over = Over::Nothing;
                self.note_said(read.known);
                self.replace(read.files, Some(saved));
                self.say(news);
            }
            Err(e) => self.say(format!("{} could not be opened: {e}", saved.name)),
        }
    }

    /// Put another playlist in the place of this one, and play it from the top. Taking
    /// that back puts this one back, and what played in it plays on where it was.
    fn replace(&mut self, tracks: Vec<PathBuf>, saved: Option<Saved>) {
        self.tags.want(tracks.iter().map(PathBuf::as_path));
        let here = self.here();
        self.list.open(tracks, saved, here);
        self.stop();
        self.filter.clear();
        self.shown = None;
        self.scroll = Scroll::default();
        if let Some(first) = self.first() {
            self.begin(first, 0.0);
        }
        self.changed = true;
    }

    /// Take in the tags that have been read since the last time. Returns whether there
    /// were any. A title that has just come in may be one the filter was waiting for.
    fn collect_tags(&mut self) -> bool {
        let any = self.tags.collect();
        if any && self.shown.is_some() {
            self.sift_in_place();
        }
        any
    }

    /// Take the file under the cursor out of the playlist. If it was the one playing, the
    /// next one plays in its place, and with none to come the playing stops.
    fn remove_under_cursor(&mut self) {
        let (row, Some(track)) = (self.scroll.cursor, self.under_cursor()) else {
            return;
        };
        let was_playing = self.list.playing() == Some(track);
        // What comes after it in the order the files play in, while it is there to count
        // from. A looped file is no longer there to loop.
        let after = match was_playing {
            true => self.onward(track, 1).next(),
            false => None,
        };
        let Some(path) = self.list.remove(track) else {
            return;
        };
        // Every file after it is a place further up now. The cursor stays on its line,
        // where the next file has come to be.
        self.sift();
        self.scroll.cursor = row.min(self.rows().saturating_sub(1));
        let after = after.map(|place| if place > track { place - 1 } else { place });
        if was_playing && !after.is_some_and(|place| self.start_at(place, 0.0)) {
            self.stop();
        }
        self.say(format!("removed {}", self.tags.title(&path)));
    }

    /// Move the file under the cursor one place down the playlist, or up it, and the
    /// cursor with it.
    fn shift_under_cursor(&mut self, down: bool) {
        // With a filter on, the place next to a file is mostly one that does not show.
        if self.shown.is_some() {
            self.say(
                "a file is moved with the whole playlist showing: escape ends the filter".into(),
            );
            return;
        }
        if let Some(to) = self.list.shift(self.scroll.cursor, down) {
            self.scroll.cursor = to;
            self.changed = true;
        }
    }

    /// Where the one playing is in the playlist: the file under the cursor, and how far
    /// into the file playing.
    fn here(&self) -> Here {
        Here {
            cursor: self.under_cursor().unwrap_or(0),
            at: self.deck.position(),
        }
    }

    /// Let go of the last change to the playlist while it is an addition that nothing has
    /// come in by, and nothing is still being read for.
    fn drop_empty(&mut self) {
        let reading = &self.reading;
        let coming = |addition| {
            reading
                .iter()
                .any(|reading| reading.asked.addition == addition)
        };
        self.list.drop_empty(coming);
    }

    /// Take back the last change to the playlist, or with `back` false make again the last
    /// one taken back. What plays plays on. Where it is taken out, the next file plays in
    /// its place, as when it is removed, and with none to come the playing stops. A
    /// playlist that comes back in place of another plays on where it was.
    fn step(&mut self, back: bool) {
        if back {
            self.drop_empty();
        }
        // What comes after the file playing if that is to go, while it is there to count
        // from.
        let out = self.list.taking_out(back);
        let gone = self.list.playing().filter(|playing| out.contains(playing));
        let after = gone.and_then(|gone| self.onward(gone, 1).find(|place| !out.contains(place)));
        let Some(stepped) = self.list.step(back, self.here()) else {
            let nothing = match back {
                true => "there is nothing to take back",
                false => "there is nothing to make again",
            };
            return self.say(nothing.into());
        };
        let news = match stepped {
            Stepped::Removal { path, place } => {
                self.sift();
                self.cursor_to(place);
                let title = self.tags.title(&path);
                match back {
                    true => format!("put back {title}"),
                    false => format!("removed {title} again"),
                }
            }
            Stepped::Move { path, place } => {
                self.sift();
                self.cursor_to(place);
                let way = if back { "back" } else { "again" };
                format!("moved {} {way}", self.tags.title(&path))
            }
            Stepped::Addition {
                count,
                place,
                number,
            } => self.stepped_addition(back, count, place, number),
            Stepped::Opening { here } => {
                self.reopened(here);
                match (back, self.list.saved()) {
                    (true, Some(saved)) => format!("back to {}", saved.name),
                    (true, None) => "back to the playlist from before".into(),
                    (false, Some(saved)) => format!("opened {} again", saved.name),
                    (false, None) => "opened the playlist again".into(),
                }
            }
        };
        if gone.is_some() {
            // Every file after one taken out is a place further up now.
            let after = after.map(|place| place - out.partition_point(|&out| out < place));
            if !after.is_some_and(|place| self.start_at(place, 0.0)) {
                self.stop();
            }
        }
        self.say(news);
    }

    /// The rest of taking back an addition of `count` files from `place` on, or of making
    /// it again: the cursor, and the playlists on the net that were being read for it.
    /// Returns what is to be said of it.
    fn stepped_addition(&mut self, back: bool, count: usize, place: usize, number: u64) -> String {
        let lists = |count: usize| match count {
            1 => "the playlist of YouTube".to_string(),
            count => format!("the {count} playlists of YouTube"),
        };
        let mut said = Vec::new();
        if back {
            self.sift();
            self.cursor_to(place);
            if count > 0 {
                said.push(format!("took out the {} added", count_of(count, "file")));
            }
            let held = self.hold(number);
            if held > 0 {
                said.push(format!("stopped reading {}", lists(held)));
            }
        } else {
            // As when they came in: a filter ends, so that they can be seen.
            self.filter.clear();
            self.shown = None;
            self.cursor_to(place);
            if count > 0 {
                said.push(format!("added {} again", count_of(count, "file")));
            }
            let again = self.read_again(number);
            if again > 0 {
                said.push(format!("reading {} again", lists(again)));
            }
        }
        match said.is_empty() {
            true => "an addition of nothing".into(),
            false => said.join("; "),
        }
    }

    /// Stop reading the playlists on the net whose tracks come in by the addition numbered
    /// `addition`, which has been taken back, and keep them for when it is made again.
    /// Returns how many there were.
    fn hold(&mut self, addition: u64) -> usize {
        let reading = std::mem::take(&mut self.reading);
        let (held, going): (Vec<Reading>, Vec<Reading>) = reading
            .into_iter()
            .partition(|reading| reading.asked.addition == addition);
        self.reading = going;
        let count = held.len();
        self.held
            .extend(held.into_iter().map(|reading| reading.asked));
        count
    }

    /// Read on in the playlists on the net that were being read for the addition numbered
    /// `addition` when it was taken back, from where they had got to. Returns how many there
    /// are.
    fn read_again(&mut self, addition: u64) -> usize {
        let held = std::mem::take(&mut self.held);
        let (again, held): (Vec<Asked>, Vec<Asked>) = held
            .into_iter()
            .partition(|asked| asked.addition == addition);
        self.held = held;
        let count = again.len();
        for asked in again {
            self.read(asked);
        }
        count
    }

    /// A playlist has come back in place of another: all of it shows, with the cursor
    /// where it was, and what played in it plays on, where it was.
    fn reopened(&mut self, here: Here) {
        self.filter.clear();
        self.shown = None;
        self.cursor_to(here.cursor);
        match self.list.playing() {
            Some(playing) if self.start_at(playing, here.at) => {}
            _ => self.stop(),
        }
    }

    /// Enter in the playlist: play the file under the cursor. In an empty playlist there
    /// is none, and the way to get one comes up.
    fn enter(&mut self) {
        if self.list.len() == 0 {
            self.open_browser();
        } else if let Some(track) = self.under_cursor() {
            self.play(track);
        }
    }

    /// Start the file at place `index` of the playlist at `at` seconds. If it will not play,
    /// that is said and noted, and what was playing goes on.
    fn start(&mut self, index: usize, at: f64) -> bool {
        let Some(path) = self.list.get(index).map(Path::to_path_buf) else {
            return false;
        };
        // The tags of a file are nearly always in by now. If not, reading them here holds
        // things up for a moment, once. A track on the net is not asked about here: that
        // takes seconds. It starts as what is known of it, and what the site says of it
        // comes in with its sound.
        let far = net::address_of(&path);
        let tag = match far {
            Some(_) => self.tags.get(&path).cloned(),
            None => Some(self.tags.get_now(&path).clone()),
        };
        let begun = match tag {
            // That the net could not be reached when a track was last asked about is
            // nothing against the track. It is asked about again, now that its turn has
            // come: the net may be back.
            Some(Tag::Bad(reason)) if far.is_none() || reason != net::UNREACHED => Err(reason),
            known => {
                let (title, duration) = match known {
                    Some(Tag::Sound { title, duration }) => (title, duration),
                    _ => (None, None),
                };
                let title = title.unwrap_or_else(|| tags::name(&path).into_owned());
                // Said only where there will be a wait: a track that was asked about
                // ahead of time starts as a file does.
                if far.is_some_and(|address| !self.net.ready(&address)) {
                    self.say(format!("asking YouTube for {title}"));
                }
                self.deck
                    .load(&path, title, duration, at)
                    .map_err(|e| e.to_string())
            }
        };
        match begun {
            Ok(()) => {
                self.now_playing(index);
                true
            }
            Err(reason) => {
                self.skip(&path, &reason);
                false
            }
        }
    }

    /// The file at place `index` of the playlist is the one that plays from now on: the
    /// mark goes to it.
    fn now_playing(&mut self, index: usize) {
        // The cursor goes along with the file that is playing while it is on it.
        let was = self.list.playing();
        if (was.is_none() || was == self.under_cursor())
            && let Some(row) = self.row_of(index)
        {
            self.scroll.cursor = row;
        }
        self.list.set_playing(Some(index));
        if let Some(path) = self.list.get(index) {
            self.heard.insert(path.to_path_buf());
            #[cfg(test)]
            REVIEW_MARKS.with(|marks| marks.borrow_mut().push(path.to_path_buf()));
        }
        self.changed = true;
    }

    /// The place in the playlist of the file that comes after the one playing: the next
    /// one that shows, in the order the files play in, or the one playing itself where that
    /// is looped. It is the one that starts when this one is over, if it will play.
    fn coming(&self) -> Option<usize> {
        let playing = self.list.playing()?;
        if self.looping == Looping::One {
            return Some(playing);
        }
        self.onward(playing, 1).next()
    }

    /// The places of the files after the one at `place` in the order the files play in, the
    /// playlist's own or its shuffle, `step` at a time: 1 goes on, -1 goes back. Only those
    /// that show are there. With the whole playlist looped they go round, each of the
    /// others once; else they end at the end of the order.
    fn onward(&self, place: usize, step: isize) -> impl Iterator<Item = usize> + '_ {
        let len = match place < self.list.len() {
            true => self.list.len() as isize,
            false => 0,
        };
        let round = self.looping == Looping::All;
        let from = match len {
            0 => 0,
            _ => self.list.turn(place, self.shuffle) as isize,
        };
        (1..len)
            .map(move |far| from + far * step)
            .map_while(move |turn| match round {
                true => Some(turn.rem_euclid(len)),
                false => (0..len).contains(&turn).then_some(turn),
            })
            .map(move |turn| self.list.at_turn(turn as usize, self.shuffle))
            .filter(move |&place| self.row_of(place).is_some())
    }

    /// The place of the file that comes first in the order the files play in, if there is
    /// any file.
    fn first(&self) -> Option<usize> {
        (self.list.len() > 0).then(|| self.list.at_turn(0, self.shuffle))
    }

    /// See to it that the file which comes next follows the one playing with no gap. Near
    /// the end of the file playing it is lined up, so that the sound runs from one into the
    /// other. It is let go of when something else comes next after all. And when the sound
    /// has gone over to it, the player goes over too. This is done every time round the
    /// loop, before the end of a file is looked for.
    ///
    /// Only a file whose tags are in, and say that it will play, is lined up: reading them
    /// here would hold up the picture. Any other starts once this one has ended, as every
    /// file did before, with a moment of silence in between.
    fn follow(&mut self) {
        let coming = self.coming();
        let path = coming.and_then(|place| self.list.get(place));
        if let LinedUp::File(lined) = &self.deck.lined_up
            && Some(lined.path.as_path()) != path
        {
            // A file was removed or moved, or a filter has changed what shows.
            if !self.deck.drop_lined_up() {
                // Too late: the sound device has the first of that file. The file before
                // it is over, then, and this goes on from it to what comes next now.
                self.go_on();
            }
            return;
        }
        if self.deck.gone_over() {
            if let Some(place) = coming {
                self.now_playing(place);
            }
            return;
        }
        let Some(path) = path else {
            return;
        };
        self.tags.want_next(path);
        // Where the sound of a track on the net is has to be asked too, and that is
        // asked ahead of time, so that the track starts as a file would when its turn
        // comes.
        if let Some(address) = net::address_of(path) {
            self.net.warm(&address);
        }
        if self.deck.wants_next()
            && let Some(Tag::Sound { duration, .. }) = self.tags.get(path)
        {
            let title = self.tags.title(path).into_owned();
            self.deck.line_up(path, title, *duration);
        }
    }

    /// Start the file at `place` at `at` seconds, or if it will not play, the nearest after
    /// it that will, in the order the files play in, from their starts. Returns `false` when
    /// none will. With a filter on, only the files that show are played.
    fn start_at(&mut self, place: usize, at: f64) -> bool {
        if self.row_of(place).is_some() && self.start(place, at) {
            return true;
        }
        self.start_after(place, 1)
    }

    /// Start the nearest file after the one at `place` that will play, in the order the
    /// files play in, going `step` files at a time: 1 on, -1 back. Returns `false` when no
    /// file that way will play.
    fn start_after(&mut self, place: usize, step: isize) -> bool {
        let places: Vec<usize> = self.onward(place, step).collect();
        places.into_iter().any(|place| self.start(place, 0.0))
    }

    /// Start the file at `place` at `at` seconds, by hand: the nearest that will play, as
    /// `start_at` has it. A shuffle begins from it, so that every other file follows it
    /// before the shuffle comes round again.
    fn begin(&mut self, place: usize, at: f64) -> bool {
        if self.shuffle {
            self.list.shuffle_from(place);
        }
        self.start_at(place, at)
    }

    /// Shuffle the order the files play in, or put the playlist's own order back. Turned
    /// on while a file plays, the shuffle begins from that file. Whatever was lined up to
    /// follow it is let go of for what follows it now, before the join.
    fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        if self.shuffle
            && let Some(playing) = self.list.playing()
        {
            self.list.shuffle_from(playing);
        }
        self.say(format!(
            "shuffle {}",
            if self.shuffle { "on" } else { "off" }
        ));
    }

    /// Loop the whole playlist, then the file playing, then nothing again.
    fn change_looping(&mut self) {
        self.looping = self.looping.after();
        self.say(self.looping.shown().unwrap_or("loop off").into());
    }

    /// What the bar says after the time: the shuffle and the loop, where they are on, and
    /// the volume.
    fn details(&self) -> String {
        let mut details = String::new();
        if self.shuffle {
            details += "shuffle   ";
        }
        if let Some(looping) = self.looping.shown() {
            details += &format!("{looping}   ");
        }
        details + &format!("vol {}", self.deck.volume)
    }

    /// Say that the file at `path` would not play and why, and keep it for the report.
    fn skip(&mut self, path: &Path, reason: &str) {
        self.skipped += 1;
        if self.skipped <= SKIPS_NAMED {
            self.notes
                .push(format!("skipped {}: {reason}", path.display()));
        }
        // A file goes by its name here, and a track on the net by what it is called.
        let name = match net::is_address(path) {
            true => self.tags.title(path).into_owned(),
            false => {
                let name = path.file_name().unwrap_or(path.as_os_str());
                name.to_string_lossy().into_owned()
            }
        };
        self.say(format!("cannot play {name}: {reason}"));
    }

    /// Put word of what has just happened on the note line for a while.
    fn say(&mut self, news: String) {
        self.news = Some((news, Instant::now() + NEWS_LINGER));
        self.changed = true;
    }

    /// Play the file at place `index` from its start, whatever was going on.
    fn play(&mut self, index: usize) {
        // A track on the net that could not be had may be there now: the net was down,
        // or the site had had enough for a while. Asked for outright, it is tried again.
        if let Some(path) = self.list.get(index)
            && net::is_address(path)
            && self.tags.bad(path).is_some()
        {
            let path = path.to_path_buf();
            self.tags.forget(&path);
        }
        // Picked by hand: a shuffle begins from it.
        if self.shuffle {
            self.list.shuffle_from(index);
        }
        if self.start(index, 0.0) {
            self.deck.set_paused(false);
        }
    }

    /// Start the sound or stop it. With nothing loaded, the file under the cursor starts, or
    /// the first one after it that will play.
    fn toggle(&mut self) {
        if self.deck.loaded.is_some() {
            self.deck.set_paused(!self.deck.paused);
        } else if let Some(track) = self.under_cursor() {
            self.begin(track, 0.0);
        }
    }

    /// Go to the next file that will play, in the order the files play in. Returns `false`
    /// when there is none. A file that is looped is left for the next all the same.
    fn next(&mut self) -> bool {
        match self.list.playing() {
            Some(playing) => self.start_after(playing, 1),
            None => false,
        }
    }

    /// Go back: to the start of this file from well into it, else to the file before.
    fn previous(&mut self) {
        let Some(playing) = self.list.playing() else {
            return;
        };
        if self.deck.position() < RESTART_AFTER && self.start_after(playing, -1) {
            return;
        }
        self.deck.seek_by(f64::NEG_INFINITY);
    }

    /// The file that was playing is over: play it again where it is looped, else go on to
    /// the next, and stop if there is none. A looped file plays again even where a filter
    /// has come to hide it, as it does when it follows itself with no gap.
    fn go_on(&mut self) {
        let again = self.looping == Looping::One
            && self
                .list
                .playing()
                .is_some_and(|playing| self.start(playing, 0.0));
        if again || self.next() {
            return;
        }
        // The list has been played through. A cursor that came along with the playing goes
        // back to the top, where the space bar starts it all again.
        let playing = self.list.playing();
        if playing.is_some() && playing == self.under_cursor() {
            self.scroll.cursor = 0;
        }
        self.stop();
    }

    /// The decoder had nothing to give of the file that is playing. Started at its
    /// beginning, the file has no sound that can be decoded, whatever its tags said: say
    /// so, remember it, and go on. Started further in, it may only have been started past
    /// its end, which a seek can do in a file that does not say how long it is, or says it
    /// wrong. Then the file is over, and nothing is held against it.
    ///
    /// A track on the net is another matter: its stream has most likely run out, or the
    /// site would not hand it over. It is started again with a stream asked for anew, and
    /// only when that gives nothing either is the track given up. Started further in, one
    /// more stream is tried, and if that has nothing there either, the track is over at
    /// that place: its sound is shorter than the site says the video is.
    fn give_up_on_playing(&mut self) {
        let at = self.deck.began_at;
        let loaded = self.deck.loaded.as_ref();
        if let Some(far) = loaded.and_then(|loaded| loaded.far.as_ref()) {
            let fresh = far.again > 0;
            return if at > 0.0 && fresh {
                self.go_on()
            } else if !self.again(at) {
                self.lost_track("its stream gives no sound")
            };
        }
        let Some(loaded) = &self.deck.loaded else {
            return self.go_on();
        };
        if self.deck.began_at == 0.0 {
            let path = loaded.path.clone();
            let reason = Failure::NoSound.to_string();
            self.tags.set_bad(&path, reason.clone());
            self.skip(&path, &reason);
        }
        self.go_on();
    }

    /// Start the track on the net that is loaded again at `at` seconds, with its stream
    /// asked for anew. Returns `false` if what is loaded is no such track, or has been
    /// started again too often already.
    fn again(&mut self, at: f64) -> bool {
        let loaded = self.deck.loaded.as_mut();
        let Some(far) = loaded.and_then(|loaded| loaded.far.as_mut()) else {
            return false;
        };
        if far.again >= TRIES {
            return false;
        }
        far.again += 1;
        if far.live {
            // Whether it is still being sent is to be asked too: what is there once it is
            // over is a recording, hours long, and nothing to go on with.
            self.net.forget(&far.address);
            far.settled = false;
        } else {
            self.net.spoil(&far.address);
        }
        self.deck.start_again(at);
        self.changed = true;
        true
    }

    /// The track on the net that is loaded cannot be had, for `reason`: say so, remember
    /// it, and go on to the next. Unless that has happened to several in a row: then it is
    /// not the tracks, and the playing stops, where going on would ask the site about
    /// every track that is left and hold the same against each.
    fn lost_track(&mut self, reason: &str) {
        let Some(loaded) = &self.deck.loaded else {
            return self.go_on();
        };
        let path = loaded.path.clone();
        self.tags.set_bad(&path, reason.to_string());
        self.skip(&path, reason);
        // Nothing of it was heard, though it was started.
        self.heard.remove(&path);
        self.lost += 1;
        if self.lost < LOST_IN_A_ROW {
            return self.go_on();
        }
        self.lost = 0;
        self.stop();
        self.say(format!(
            "stopped: {LOST_IN_A_ROW} in a row could not be had from the net, the last because {reason}"
        ));
    }

    /// The file that is playing has been heard to its end, as far as the sound engine
    /// can tell. A track on the net may only have been cut off: its stream gave out before
    /// its time. Then it is taken up again where it stopped. Anything else is over, and
    /// the next file plays.
    fn ended(&mut self) {
        let cut_off_at = self.deck.loaded.as_ref().and_then(|loaded| {
            let far = loaded.far.as_ref()?;
            let position = self.deck.position();
            match loaded.duration {
                Some(end) => (end - position > CUT_SHORT).then_some(position),
                // What is sent as it happens has no end of its own, and is taken up
                // where it is now.
                None => far.live.then_some(0.0),
            }
        });
        if !cut_off_at.is_some_and(|at| self.again(at)) {
            self.go_on();
        }
    }

    /// Something is to be heard, or will be in a moment. That ends a row of tracks that
    /// could not be had, and a track on the net that has played for a while counts as
    /// one that has given no trouble yet.
    fn heard(&mut self) {
        if !self.deck.audio.begun() {
            return;
        }
        self.lost = 0;
        let played = self.deck.position() - self.deck.began_at;
        let loaded = self.deck.loaded.as_mut();
        if let Some(far) = loaded.and_then(|loaded| loaded.far.as_mut())
            && far.again > 0
            && played > STEADY
        {
            far.again = 0;
        }
    }

    /// Take in what the site says of the track on the net that is loaded, once it has
    /// been asked: what the track is called and how long it is. Until then the track goes
    /// by what a playlist said of it, or by its address. This is done every time round the
    /// loop, and nearly always there is nothing to do.
    fn settle(&mut self) {
        let Some(loaded) = &mut self.deck.loaded else {
            return;
        };
        let Some(far) = &mut loaded.far else {
            return;
        };
        if far.settled {
            return;
        }
        let Some(facts) = self.net.peek(&far.address) else {
            return;
        };
        // It was being sent as it happened, and is not any more.
        let over = far.live && !facts.live;
        far.settled = true;
        far.live = facts.live;
        if let Some(title) = &facts.title {
            loaded.title.clone_from(title);
        }
        loaded.duration = facts.duration;
        let (path, title, duration) = (loaded.path.clone(), facts.title, facts.duration);
        self.tags.set(&path, Tag::Sound { title, duration });
        self.changed = true;
        // A title that has just come in may be one the filter was waiting for.
        if self.shown.is_some() {
            self.sift_in_place();
        }
        if over {
            self.go_on();
        }
    }

    fn stop(&mut self) {
        self.deck.unload();
        self.list.set_playing(None);
        self.changed = true;
    }

    /// Move the cursor `by` lines, as far as the ends of what shows of the playlist.
    fn move_cursor(&mut self, by: isize) {
        self.scroll.step(by, self.rows());
    }

    /// Move the cursor a line down or up. From the last line that shows of the playlist
    /// down is the first, and from the first up is the last.
    fn step_cursor(&mut self, down: bool) {
        self.scroll.step_round(down, self.rows());
    }

    /// Something the mouse did, in a terminal of `size` columns and lines. Where that comes
    /// to the same as a key being pressed, the key is returned, and the caller is to take
    /// it for one. `bar_up` says whether the bar is showing where a visual fills the
    /// terminal: it comes and goes there. Under a list it is there if it has the room.
    ///
    /// One click does the thing: it plays a file, goes into a folder, marks a file there,
    /// opens a saved playlist. A click is the left button going down on a line and coming
    /// up on the same one. The right button goes back.
    ///
    /// The bar is the same wherever it shows. A click on its upper line goes to that place
    /// in the file, and with the button held the place goes along with the mouse. A click
    /// on its lower line stops the sound and starts it, and the wheel over either is the
    /// volume.
    ///
    /// Over a visual the wheel is the volume wherever it is turned, a click on the picture
    /// goes on to the next visual, and the right button goes back to the playlist.
    fn mouse(&mut self, mouse: Mouse, size: (u32, u32), bar_up: bool) -> Option<Key> {
        // The click that brings the window of the terminal to the front was meant for the
        // window, and not for what happens to be under the mouse: with one click playing
        // a file, every such click would play one. The button coming up again finds
        // nothing held, and does nothing.
        if let MouseDid::Down(_) = mouse.did
            && let Some(since) = self.front_since.take()
            && since.elapsed() < FRONT_CLICK
        {
            return None;
        }
        let (cols, rows) = size;
        let frame = Frame::of(rows);
        // Once the mouse holds the place in the file, it is the place it moves, wherever
        // on the screen it goes.
        if self.scrub.is_some() {
            match mouse.did {
                MouseDid::Dragged(Button::Left) => {
                    self.scrub_to(mouse.x, cols, false);
                    return None;
                }
                MouseDid::Up(Button::Left) => {
                    self.scrub_to(mouse.x, cols, true);
                    self.scrub = None;
                    return None;
                }
                _ => {}
            }
        }
        let at = self.at();
        let bar_up = if at == At::Visual {
            bar_up && rows >= 2
        } else {
            frame.bar
        };
        let on_bar = match rows.checked_sub(mouse.y) {
            Some(2) if bar_up => Some(BarLine::Played),
            Some(1) if bar_up => Some(BarLine::Title),
            _ => None,
        };
        if let Some(bar_line) = on_bar {
            match (mouse.did, bar_line) {
                (MouseDid::Down(Button::Left), BarLine::Played) => {
                    self.grab = None;
                    // A file that does not say how long it is has no place on the line.
                    if self.place_at(mouse.x, cols).is_some() {
                        self.scrub = Some(Scrub {
                            wanted: None,
                            sought: Instant::now(),
                            at: None,
                        });
                        self.scrub_to(mouse.x, cols, true);
                    }
                    return None;
                }
                (MouseDid::Down(Button::Left), BarLine::Title) => {
                    self.grab = None;
                    self.toggle();
                    self.changed = true;
                    return None;
                }
                (MouseDid::WheelUp | MouseDid::WheelDown, _) => {
                    self.deck.change_volume(mouse.did == MouseDid::WheelUp);
                    self.changed = true;
                    return None;
                }
                _ => {}
            }
        }
        if at == At::Visual {
            return match mouse.did {
                MouseDid::WheelUp | MouseDid::WheelDown => {
                    self.deck.change_volume(mouse.did == MouseDid::WheelUp);
                    self.changed = true;
                    None
                }
                // What these come to is in the hands of whoever draws the visuals, and
                // has a key each already.
                MouseDid::Down(Button::Left) => Some(Key::Char('v')),
                MouseDid::Down(Button::Right) => Some(Key::Escape),
                // A button that went down on the playlist and comes up here, a key
                // having brought the visual up meanwhile, holds nothing any more.
                MouseDid::Up(Button::Left) => {
                    self.grab = None;
                    None
                }
                _ => None,
            };
        }
        // A click on a key that the note line names is that key pressed.
        if mouse.did == MouseDid::Down(Button::Left) && frame.note == Some(mouse.y) {
            self.grab = None;
            return self.key_on_note(mouse.x, cols);
        }
        let line = self.line_at(&frame, mouse.y);
        match mouse.did {
            MouseDid::WheelUp => self.roll(-WHEEL_LINES),
            MouseDid::WheelDown => self.roll(WHEEL_LINES),
            MouseDid::Down(Button::Left) => self.press(line),
            MouseDid::Dragged(Button::Left) => self.drag(&frame, mouse.y, line),
            MouseDid::Up(Button::Left) => self.let_go(line),
            MouseDid::Down(Button::Right) => self.go_back(),
            _ => {}
        }
        None
    }

    /// What the keys do on the screen that is showing, for the note line.
    fn keys_for(&self) -> &'static [(&'static str, &'static str)] {
        if self.help.is_some() {
            return HELP_KEYS;
        }
        match &self.over {
            Over::Browser(_) => BROWSER_KEYS,
            Over::Picker(_) => PICKER_KEYS,
            _ if self.shown.is_some() => FILTERED_KEYS,
            _ => LIST_KEYS,
        }
    }

    /// Whether the note line names the keys just now. It does not while something is being
    /// typed on it, nor while it tells of something that has just happened. The list of
    /// keys has nothing else to say there.
    fn note_names_keys(&self) -> bool {
        self.help.is_some()
            || (self.news.is_none()
                && !matches!(self.over, Over::Filter | Over::Save(_) | Over::Address(_)))
    }

    /// The key that a click on column `x` of the note line comes to: the one named there.
    fn key_on_note(&self, x: u32, cols: u32) -> Option<Key> {
        if !self.note_names_keys() {
            return None;
        }
        let keys = self.keys_for();
        key_named(keys[views::key_at(keys, x, cols)?].0)
    }

    /// The window of the terminal came to the front, or went to the back. Whatever the
    /// mouse was holding is let go of: its button may come up where nobody reports it, and
    /// a click that began before the window was in front was not a click on this.
    fn focus(&mut self, front: bool) {
        self.grab = None;
        self.scrub = None;
        self.front_since = front.then(Instant::now);
    }

    /// The place in the loaded file that column `x` of the bar stands for, in seconds, in
    /// a terminal `cols` columns wide: the middle of the column. `None` if no file is
    /// loaded, or one that does not say how long it is.
    fn place_at(&self, x: u32, cols: u32) -> Option<f64> {
        let duration = self.deck.loaded.as_ref()?.duration?;
        (cols > 0).then(|| (f64::from(x.min(cols - 1)) + 0.5) / f64::from(cols) * duration)
    }

    /// The mouse holds the place in the file and is over column `x` of the bar. The sound
    /// goes there at once if `now` says so. Otherwise it goes there when it is next due
    /// to, which `scrub_along` sees to: the mouse comes over many columns in a moment, and
    /// every start of the sound starts a decoder.
    fn scrub_to(&mut self, x: u32, cols: u32, now: bool) {
        let to = self.place_at(x, cols);
        let Some(scrub) = &mut self.scrub else {
            return;
        };
        scrub.wanted = to.or(scrub.wanted);
        if now {
            self.scrub_now();
        }
    }

    /// Take the sound to where the mouse has dragged the place in the file, if it has
    /// been long enough since it last went anywhere. This is done every time round the
    /// loop.
    ///
    /// A track on the net is not taken along: it takes seconds to start at another place,
    /// and every start is a connection made to the site and dropped again. It goes to
    /// where the button is let go.
    fn scrub_along(&mut self) {
        let far = |loaded: &Loaded| loaded.far.is_some();
        if self.deck.loaded.as_ref().is_some_and(far) {
            return;
        }
        if self
            .scrub
            .is_some_and(|scrub| scrub.sought.elapsed() >= SCRUB_PERIOD)
        {
            self.scrub_now();
        }
    }

    /// Take the sound to where the mouse holds the place in the file, if it has moved.
    fn scrub_now(&mut self) {
        if let Some(scrub) = &mut self.scrub
            && let Some(to) = scrub.wanted.take()
        {
            // A button that comes up where it went down asks for the place the sound
            // has just gone to. To go there again would start the sound a second time.
            if scrub.at == Some(to) {
                return;
            }
            scrub.sought = Instant::now();
            scrub.at = Some(to);
            self.deck.seek_to(to);
            self.changed = true;
        }
    }

    /// The line of the list that is showing which is on line `y` of the terminal, counted
    /// from the top of the list. It may be past the end of the list.
    fn line_at(&self, frame: &Frame, y: u32) -> Option<usize> {
        let (first, height) = frame.list;
        let top = match &self.over {
            Over::Browser(browser) => browser.scroll.top,
            Over::Picker(picker) => picker.scroll.top,
            Over::Nothing | Over::Filter | Over::Save(_) | Over::Address(_) => self.scroll.top,
        };
        (first..first + height)
            .contains(&y)
            .then(|| top + (y - first) as usize)
    }

    /// The left button went down, over line `line` of the list if it was over the list.
    fn press(&mut self, line: Option<usize>) {
        self.grab = None;
        let at = self.at();
        let lines = match (at, &self.over) {
            // Any click puts the list of keys away, as any key does.
            (At::Help, _) => {
                self.help = None;
                self.changed = true;
                return;
            }
            // The mouse has nothing to say to a name or an address that is being typed.
            (At::Save | At::Address | At::Visual, _) => return,
            (_, Over::Browser(browser)) => browser.entries().len(),
            (_, Over::Picker(picker)) => picker.lists.len(),
            (_, _) => self.rows(),
        };
        let Some(line) = line else {
            return;
        };
        // An empty playlist says that Enter brings up the folders. So does a click on it.
        if at == At::List && self.list.len() == 0 {
            self.open_browser();
            return;
        }
        if line >= lines {
            return;
        }
        match &mut self.over {
            Over::Browser(browser) => browser.scroll.cursor = line,
            Over::Picker(picker) => picker.scroll.cursor = line,
            _ => self.scroll.cursor = line,
        }
        self.grab = Some(Grab {
            at,
            line,
            moved: false,
            pull: None,
        });
        self.changed = true;
    }

    /// The mouse moved with the left button held, to line `y` of the terminal, which is
    /// line `line` of the list if it is over the list.
    ///
    /// A file of the playlist that is held goes along, to the line the mouse is over. Where
    /// the mouse is at an edge of the list, or past it, and there is more of the list that
    /// way, the file is pulled on a line at a time instead, for as long as the mouse stays
    /// there, and the list follows it. In any other list, a button that leaves its line is
    /// just no click any more.
    fn drag(&mut self, frame: &Frame, y: u32, line: Option<usize>) {
        let Some(mut grab) = self.grab else {
            return;
        };
        if line == Some(grab.line) && !grab.moved {
            return;
        }
        let first_move = !grab.moved;
        let pulled = grab.pull.take();
        grab.moved = true;
        if grab.at == At::List && self.at() == At::List {
            if self.shown.is_some() {
                // This says why not, and need not say it for every line the mouse crosses.
                if first_move {
                    self.shift_under_cursor(true);
                }
            } else {
                let (first, height) = frame.list;
                let margin = Scroll::margin(height as usize) as u32;
                let more_above = self.scroll.top > 0;
                let more_below = self.scroll.top + (height as usize) < self.rows();
                if y < first + margin && more_above {
                    grab.pull = Some(Pull::begun(false, pulled));
                } else if y + margin >= first + height && more_below {
                    grab.pull = Some(Pull::begun(true, pulled));
                } else {
                    // Past an end of the list that is all on screen, the end is as far
                    // as it goes.
                    let to = match line {
                        Some(line) => line,
                        None if y < first => 0,
                        None => usize::MAX,
                    };
                    self.carry_to(to);
                }
            }
        }
        self.grab = Some(grab);
    }

    /// Move the file under the cursor to line `line` of the playlist, or as near as the
    /// playlist goes, and the cursor with it.
    fn carry_to(&mut self, line: usize) {
        let to = line.min(self.rows().saturating_sub(1));
        while self.scroll.cursor != to {
            let from = self.scroll.cursor;
            self.shift_under_cursor(from < to);
            if self.scroll.cursor == from {
                break;
            }
        }
    }

    /// Pull the file that the mouse holds at an edge of the playlist a line further, if
    /// it is time to. This is done every time round the loop.
    fn pull_along(&mut self) {
        // Only while the playlist is what shows: a key may have put something over it
        // with the button still down.
        if self.at() != At::List {
            return;
        }
        if let Some(grab) = &mut self.grab
            && let Some(pull) = &mut grab.pull
            && pull.last.elapsed() >= PULL_PERIOD
        {
            pull.last = Instant::now();
            let down = pull.down;
            self.shift_under_cursor(down);
        }
    }

    /// The left button came up, over line `line` of the list if it was over the list.
    fn let_go(&mut self, line: Option<usize>) {
        let Some(grab) = self.grab.take() else {
            return;
        };
        if grab.moved || grab.at != self.at() || line != Some(grab.line) {
            return;
        }
        match &mut self.over {
            Over::Browser(browser) => browser.click(grab.line),
            Over::Picker(picker) => {
                picker.scroll.cursor = grab.line;
                self.open_picked();
            }
            Over::Save(_) | Over::Address(_) => return,
            Over::Nothing | Over::Filter => {
                // A filter that is being typed is kept, as Enter keeps it.
                self.over = Over::Nothing;
                if let Some(track) = self.track_at(grab.line) {
                    self.scroll.cursor = grab.line;
                    self.play(track);
                }
            }
        }
        self.changed = true;
    }

    /// The right button: back out of what is showing, as far as there is a way back.
    fn go_back(&mut self) {
        if self.help.is_some() {
            self.help = None;
        } else {
            match &mut self.over {
                Over::Browser(browser) => browser.back(),
                Over::Picker(_) => self.over = Over::Nothing,
                _ => return,
            }
        }
        self.grab = None;
        self.changed = true;
    }

    /// Move the list that is showing `by` lines, the way a wheel does.
    fn roll(&mut self, by: isize) {
        let page = self.page;
        if let Some(top) = &mut self.help {
            // Where it is drawn, this is brought back to the last line that shows anything.
            *top = top.saturating_add_signed(by);
        } else {
            match &mut self.over {
                Over::Browser(browser) => {
                    let count = browser.entries().len();
                    browser.scroll.roll(by, count, page);
                }
                Over::Picker(picker) => picker.scroll.roll(by, picker.lists.len(), page),
                // The playlist shows under these, and behind a visual it is not seen.
                Over::Nothing | Over::Filter | Over::Save(_) | Over::Address(_) if !self.visual => {
                    let rows = self.rows();
                    self.scroll.roll(by, rows, page);
                }
                _ => return,
            }
        }
        self.changed = true;
    }

    /// Whether something on screen has gone out of date since this was last asked.
    fn take_changed(&mut self) -> bool {
        if let Some((_, until)) = self.news
            && Instant::now() >= until
        {
            self.news = None;
            self.changed = true;
        }
        std::mem::take(&mut self.changed)
    }

    /// How many files the playlist has, and how long it plays, once the length of every
    /// file in it is known. Files that cannot be played count for no time.
    fn summary(&self) -> String {
        let tracks = self.list.tracks();
        // With a filter on, how much of the list shows says more than how long all of it is.
        if let Some(shown) = &self.shown {
            return format!("{} of {}", shown.len(), count_of(tracks.len(), "file"));
        }
        let mut summary = match tracks.len() {
            0 => return String::new(),
            1 => "1 file".to_string(),
            count => format!("{count} files"),
        };
        let total: Option<f64> = tracks
            .iter()
            .map(|path| match self.tags.get(path) {
                Some(Tag::Sound { duration, .. }) => *duration,
                Some(Tag::Bad(_)) => Some(0.0),
                None => None,
            })
            .sum();
        if let Some(total) = total {
            summary += &format!("   {}", views::clock_text(total));
        }
        summary
    }
}

/// Draw the playlist and everything around it, over `cover` if one is to lie behind it: the
/// cover of the album of the file that plays, drawn with the glyphs of `blitter`.
fn draw_playlist(
    term: &mut Term,
    bar: PanelId,
    player: &mut Player,
    cover: Option<&Backdrop>,
    blitter: Blitter,
) {
    let (_, rows) = term.size();
    let frame = Frame::of(rows);
    player.page = frame.list.1 as usize;
    player.scroll.settle(player.rows(), player.page);
    // The files on screen are the ones whose tags are wanted soonest.
    let (tracks, shown) = (player.list.tracks(), player.shown.as_deref());
    let lines = player.scroll.top..player.scroll.top + player.page;
    let on_screen = lines.filter_map(|row| match shown {
        Some(shown) => tracks.get(*shown.get(row)?),
        None => tracks.get(row),
    });
    player.tags.want_first(on_screen.map(PathBuf::as_path));

    term.erase();
    // The cover goes down first, and the list is written over it. One that cannot be drawn
    // is left out whole: the light it would give the ground behind the titles goes with it.
    let cover = cover.filter(|cover| {
        let (pixels, at) = cover.pixels();
        term.blit_kept(pixels, at.width, at.height, at.x, at.y, blitter)
            .is_ok()
    });
    let what = match player.list.saved() {
        Some(saved) if player.list.changed() => format!("playlist: {} (changed)", saved.name),
        Some(saved) => format!("playlist: {}", saved.name),
        None => "playlist".into(),
    };
    let filter = format!("/{}", player.filter);
    let only = player.shown.is_some().then_some(filter.as_str());
    views::draw_heading(term, &frame, &what, only, &player.summary());
    let list = views::List {
        tracks: player.list.tracks(),
        shown: player.shown.as_deref(),
        tags: &player.tags,
        playing: player.list.playing(),
        paused: player.deck.paused,
        waiting: player.deck.waiting(),
        scroll: player.scroll,
        empty: player.says_when_empty(),
        cover,
    };
    views::draw_list(term, &frame, &list);
    let passing = format!("{} of {}", player.rows(), player.list.len());
    let hint = match &player.over {
        Over::Save(typed) => player.name_hint(typed),
        Over::Address(typed) => player.address_hint(typed),
        _ => String::new(),
    };
    let note = match (&player.over, &player.news) {
        // What is being typed is not to be covered by news.
        (Over::Filter, _) => Note::Prompt {
            label: "filter:",
            typed: &player.filter,
            hint: &passing,
        },
        (Over::Save(typed), _) => Note::Prompt {
            label: "save as:",
            typed,
            hint: &hint,
        },
        (Over::Address(typed), _) => Note::Prompt {
            label: "address:",
            typed,
            hint: &hint,
        },
        (_, Some((news, _))) => Note::News(news),
        (_, None) => Note::Keys(player.keys_for()),
    };
    views::draw_note(term, &frame, &note);
    if frame.bar {
        let details = player.details();
        views::draw_bar(term, bar, &player.deck.bar(&details));
    } else {
        term.hide_panel(bar);
    }
}

/// Draw the browser and everything around it.
fn draw_browser(term: &mut Term, bar: PanelId, player: &mut Player) {
    let (_, rows) = term.size();
    let frame = Frame::of(rows);
    player.page = frame.list.1 as usize;
    let Over::Browser(browser) = &mut player.over else {
        return;
    };
    browser.scroll.settle(browser.entries().len(), player.page);

    term.erase();
    let place = player.places.shown(browser.folder());
    let marked = match browser.marked().len() {
        0 => String::new(),
        count => format!("{count} marked"),
    };
    views::draw_heading(term, &frame, "add music from", Some(&place), &marked);
    let unread = [
        "This folder cannot be read.",
        browser.trouble().unwrap_or(""),
    ];
    let folder = views::Folder {
        entries: browser.entries(),
        marked: browser.marked(),
        scroll: browser.scroll,
        empty: if browser.trouble().is_some() {
            &unread
        } else {
            EMPTY_FOLDER
        },
    };
    views::draw_folder(term, &frame, &folder);
    let note = match &player.news {
        Some((news, _)) => Note::News(news),
        None => Note::Keys(BROWSER_KEYS),
    };
    debug_assert!(std::ptr::eq(BROWSER_KEYS, player.keys_for()));
    views::draw_note(term, &frame, &note);
    if frame.bar {
        let details = player.details();
        views::draw_bar(term, bar, &player.deck.bar(&details));
    } else {
        term.hide_panel(bar);
    }
}

/// Draw the saved playlists and everything around them.
fn draw_picker(term: &mut Term, bar: PanelId, player: &mut Player) {
    let (_, rows) = term.size();
    let frame = Frame::of(rows);
    player.page = frame.list.1 as usize;
    let Over::Picker(picker) = &mut player.over else {
        return;
    };
    picker.scroll.settle(picker.lists.len(), player.page);

    term.erase();
    let folder = player.places.playlists.as_deref();
    let folder = folder.map(|folder| player.places.shown(folder));
    views::draw_heading(term, &frame, "open a playlist from", folder.as_deref(), "");
    let lines: Vec<(&str, String)> = picker
        .lists
        .iter()
        .zip(&picker.counts)
        .map(|(saved, count)| {
            let holds = count.map_or("cannot be read".into(), |count| count_of(count, "file"));
            (saved.name.as_str(), holds)
        })
        .collect();
    let unread = [
        "The saved playlists cannot be listed.",
        picker.trouble.as_deref().unwrap_or(""),
    ];
    let empty: &[&str] = if picker.trouble.is_some() {
        &unread
    } else {
        NOTHING_SAVED
    };
    views::draw_lines(term, &frame, &lines, picker.scroll, empty);
    let note = match &player.news {
        Some((news, _)) => Note::News(news),
        None => Note::Keys(PICKER_KEYS),
    };
    debug_assert!(std::ptr::eq(PICKER_KEYS, player.keys_for()));
    views::draw_note(term, &frame, &note);
    if frame.bar {
        let details = player.details();
        views::draw_bar(term, bar, &player.deck.bar(&details));
    } else {
        term.hide_panel(bar);
    }
}

/// The keys set out for a terminal of `cols` columns: in one column, or in two side by side
/// where there is room, with what is used most on the left.
fn help_columns(cols: u32) -> Vec<Vec<HelpLine<'static>>> {
    let set_out = |places: &'static [(&str, &[(&str, &str)])]| {
        let mut lines = Vec::new();
        for (place, keys) in places {
            if !lines.is_empty() {
                lines.push(HelpLine::Blank);
            }
            lines.push(HelpLine::Title(place));
            lines.extend(keys.iter().map(|(key, does)| HelpLine::Key(key, does)));
        }
        lines
    };
    if cols >= TWO_COLUMNS_FROM {
        let (left, right) = KEYS.split_at(KEYS.len() / 2);
        vec![set_out(left), set_out(right)]
    } else {
        vec![set_out(KEYS)]
    }
}

/// Draw the list of keys and everything around it.
fn draw_help(term: &mut Term, bar: PanelId, player: &mut Player) {
    let (cols, rows) = term.size();
    let frame = Frame::of(rows);
    player.page = frame.list.1 as usize;
    let columns = help_columns(cols);
    // It scrolls no further than it takes to show its last line.
    let longest = columns.iter().map(Vec::len).max().unwrap_or(0);
    let top = player
        .help
        .unwrap_or(0)
        .min(longest.saturating_sub(player.page));
    player.help = Some(top);

    term.erase();
    let more = if longest > player.page {
        "↑ ↓ show the rest"
    } else {
        ""
    };
    views::draw_heading(term, &frame, "keys", None, more);
    views::draw_help(term, &frame, &columns, top);
    views::draw_note(term, &frame, &Note::Keys(player.keys_for()));
    if frame.bar {
        let details = player.details();
        views::draw_bar(term, bar, &player.deck.bar(&details));
    } else {
        term.hide_panel(bar);
    }
}

/// What comes after the time in the bar while a visual shows: the volume, the visual, and
/// the place in the playlist of the file that is playing.
fn visual_details(player: &Player, visual: &str) -> String {
    let mut details = format!("{}   {visual}", player.details());
    if let Some(playing) = player.list.playing()
        && player.list.len() > 1
    {
        details += &format!("   {}/{}", playing + 1, player.list.len());
    }
    details
}

/// What lies over the playlist and takes the keys while it is there.
enum Over {
    Nothing,
    /// The folders on disk, to add music from.
    Browser(Browser),
    /// The filter of the playlist is being typed.
    Filter,
    /// The name to save the playlist under is being typed. This holds what has been so far.
    Save(String),
    /// The address of something on the net is being typed, to add what it leads to.
    Address(String),
    /// The saved playlists, to open one of.
    Picker(Picker),
}

/// A playlist on the net that is being read.
struct Reading {
    /// What its reader hands over.
    came: Receiver<Came>,
    asked: Asked,
}

/// A playlist on the net that was asked for: where it is, the addition its tracks come in
/// by, and how many of them have come in.
struct Asked {
    address: Address,
    /// The number of the addition, or 0 for none that can be taken back: the command line
    /// asked for it.
    addition: u64,
    had: usize,
}

/// What the reader of a playlist on the net hands over.
enum Came {
    /// A track of it.
    Track(Listed),
    /// The end of it, and what the reading came to.
    Done(std::result::Result<net::ListRead, String>),
}

/// The addresses in what was typed, with spaces between them, each of something that can
/// be played. If one of them will not do, the reason why it will not.
fn addresses(typed: &str) -> std::result::Result<Vec<Address>, String> {
    let read = |word: &str| match net::address(word) {
        None => Err("that is no address of YouTube".to_string()),
        Some(Err(reason)) => Err(reason),
        Some(Ok(address)) => match address.trouble() {
            Some(trouble) => Err(trouble),
            None => Ok(address),
        },
    };
    typed.split_whitespace().map(read).collect()
}

/// The saved playlists as they were found when they were brought up.
struct Picker {
    lists: Vec<Saved>,
    /// How many files each of them holds, where that could be read.
    counts: Vec<Option<usize>>,
    scroll: Scroll,
    /// Why they could not be listed, if they could not.
    trouble: Option<String>,
}

/// The key that a name on the note line stands for, where it stands for one key. "↑ ↓"
/// stands for two, and "any key" for the one that does nothing else on any screen.
fn key_named(name: &str) -> Option<Key> {
    let mut letters = name.chars();
    Some(match (name, letters.next(), letters.next()) {
        ("enter", ..) => Key::Enter,
        ("space", ..) => Key::Char(' '),
        ("tab", ..) => Key::Tab,
        ("esc" | "any key", ..) => Key::Escape,
        ("→", ..) => Key::Right,
        ("←", ..) => Key::Left,
        (_, Some(letter), None) => Key::Char(letter),
        _ => return None,
    })
}

/// What fills the terminal and takes the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    /// The playlist.
    List,
    /// A visual that moves to the sound.
    Visual,
    /// The folders on disk, over the playlist.
    Browser,
    /// The playlist, with its filter being typed.
    Filter,
    /// The playlist, with the name to save it under being typed.
    Save,
    /// The playlist, with the address of something to add being typed.
    Address,
    /// The saved playlists, over the playlist.
    Picker,
    /// The list of keys, over everything.
    Help,
}

/// Changes the visual by itself. Each one is shown for a time, and the change is then held
/// back a little for a beat to land on. Every visual has its turn before any comes again.
struct Auto {
    on: bool,
    /// Seconds each visual is shown.
    every: f32,
    /// Seconds the visual now showing has been shown, not counting pauses.
    shown: f32,
    /// The count of beats when last looked at.
    beats: u64,
    /// The visuals still to come this time round. The next one is last.
    to_come: Vec<usize>,
    /// What the order of each round is worked out from.
    chance: u32,
}

impl Auto {
    /// `every` is the time asked for, if any was: then it starts switched on. `seed` sets
    /// the order the visuals come in.
    fn new(every: Option<f64>, seed: u32) -> Self {
        Self {
            on: every.is_some(),
            every: every.map_or(AUTO_EVERY, |seconds| seconds as f32),
            shown: 0.0,
            beats: 0,
            to_come: Vec::new(),
            // The numbers below never leave zero once they are there.
            chance: seed | 1,
        }
    }

    /// Switch it on or off. Either way the visual showing starts its time again.
    fn toggle(&mut self) {
        self.on = !self.on;
        self.shown = 0.0;
    }

    /// The visual showing has just been changed, by this or by a key.
    fn restart(&mut self) {
        self.shown = 0.0;
    }

    /// Whether it is time for the next visual, now that the one showing has been shown for
    /// `dt` more seconds and the count of beats stands at `beats`.
    fn due(&mut self, dt: f32, beats: u64) -> bool {
        let beat = beats > self.beats;
        self.beats = beats;
        if !self.on {
            return false;
        }
        self.shown += dt;
        self.shown >= self.every + AUTO_WAIT || (beat && self.shown >= self.every)
    }

    /// The visual to show after `current`, out of `count`.
    fn pick(&mut self, current: usize, count: usize) -> usize {
        if count < 2 {
            return current;
        }
        loop {
            if self.to_come.is_empty() {
                // A new round: all of them, shuffled by swapping each in turn with one
                // picked at random from those before it and itself.
                self.to_come = (0..count).collect();
                for last in (1..count).rev() {
                    self.chance ^= self.chance << 13;
                    self.chance ^= self.chance >> 17;
                    self.chance ^= self.chance << 5;
                    self.to_come.swap(last, self.chance as usize % (last + 1));
                }
            }
            // The one showing has had its turn, whenever it comes up.
            match self.to_come.pop() {
                Some(next) if next != current => return next,
                _ => {}
            }
        }
    }
}

/// How fast pictures are being drawn.
struct Pace {
    frames: u64,
    draw_total: Duration,
    draw_worst: Duration,
    /// Time spent playing rather than paused.
    playing: Duration,
    /// The line shown on screen, and what it was last worked out from.
    line: String,
    since: Instant,
    frames_then: u64,
    draw_then: Duration,
}

impl Pace {
    fn new() -> Self {
        Self {
            frames: 0,
            draw_total: Duration::ZERO,
            draw_worst: Duration::ZERO,
            playing: Duration::ZERO,
            line: String::new(),
            since: Instant::now(),
            frames_then: 0,
            draw_then: Duration::ZERO,
        }
    }

    /// Count a picture that took `draw` to draw, `step` after the one before.
    fn count(&mut self, draw: Duration, step: Duration) {
        self.frames += 1;
        self.draw_total += draw;
        self.draw_worst = self.draw_worst.max(draw);
        self.playing += step;
        let elapsed = self.since.elapsed();
        if elapsed >= PACE_PERIOD {
            let frames = (self.frames - self.frames_then) as f64;
            let draw = (self.draw_total - self.draw_then).as_secs_f64() * 1e3 / frames;
            let rate = frames / elapsed.as_secs_f64();
            self.line = format!(" {rate:5.1} fps  {draw:4.1} ms ");
            self.since = Instant::now();
            self.frames_then = self.frames;
            self.draw_then = self.draw_total;
        }
    }
}

/// A count of things with the word for them: "1 file", "3 files".
fn count_of(count: usize, what: &str) -> String {
    match count {
        0 => format!("no {what}s"),
        1 => format!("1 {what}"),
        _ => format!("{count} {what}s"),
    }
}

/// What happened, printed once the terminal is restored.
pub struct Report {
    /// Files that began to play.
    started: usize,
    /// Pictures of a visual that were drawn, and the time they were drawn in.
    frames: u64,
    playing: Duration,
    draw_total: Duration,
    draw_worst: Duration,
    blitter: Blitter,
    picture: (usize, usize),
    terminal: (u32, u32),
    sound: String,
    notes: Vec<String>,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{NAME}: played {}", count_of(self.started, "file"))?;
        // How fast pictures were drawn says something only if a visual was shown.
        if self.frames > 0 {
            let rate = if self.playing.is_zero() {
                0.0
            } else {
                self.frames as f64 / self.playing.as_secs_f64()
            };
            writeln!(f, ", {} pictures at {rate:.1} a second", self.frames)?;
            writeln!(
                f,
                "  {} glyphs: {}x{} sub-pixels in {}x{} cells",
                self.blitter.name(),
                self.picture.0,
                self.picture.1,
                self.terminal.0,
                self.terminal.1,
            )?;
            writeln!(
                f,
                "  draw {:.1} ms average, {:.1} ms worst",
                self.draw_total.as_secs_f64() * 1e3 / self.frames as f64,
                self.draw_worst.as_secs_f64() * 1e3
            )?;
        } else {
            writeln!(f)?;
        }
        writeln!(f, "  sound: {}", self.sound)?;
        self.notes
            .iter()
            .try_for_each(|note| writeln!(f, "note: {note}"))
    }
}

/// What the music player starts out with.
#[derive(Debug, Default)]
pub struct Start {
    /// The files to put in the playlist. There may be none.
    pub tracks: Vec<PathBuf>,
    /// What there is to say about how they were found. It is shown at the start, and
    /// again in the report.
    pub said: Vec<String>,
    /// The playlist file they were read from, when one was named and nothing else: then
    /// the playlist goes by its name, and saving it writes that file.
    pub saved: Option<Saved>,
    /// What playlists said of the tracks on the net among them: what each is called, and
    /// how long it is.
    pub known: Vec<library::Said>,
    /// The playlists on the net that were named. What they hold is not known yet: it is
    /// read once the player is up, and comes in at the end of the playlist.
    pub lists: Vec<Address>,
}

/// Run the music player on what `start` holds. The first file of the playlist that will
/// play starts at once. `notes` are added to and end up in the report.
pub fn run(options: &Options, start: Start, mut notes: Vec<String>) -> Result<Report> {
    // The sound device is opened before the terminal is taken over, so that anything the
    // sound libraries print lands on an ordinary screen.
    let clock = Clock::new();
    let mut audio = if options.audio {
        Audio::open(clock.reporter()).unwrap_or_else(|e| {
            notes.push(format!("no sound: {e}"));
            Audio::open_silent(clock.reporter())
        })
    } else {
        Audio::open_silent(clock.reporter())
    };
    audio.set_volume(options.volume);
    // What is on the net is asked about in one place, by the sound when a track is to
    // play, and by the playlist for what the track is called.
    let net = Arc::new(Net::new());
    audio.find_with(net::finder(&net));

    let mut term = Term::new()?;
    if options.mouse && !term.hear_mouse() {
        notes.push("the terminal could not be asked for the mouse".into());
    }
    term.set_backdrop(views::GROUND);
    let blitter = crate::choose_blitter(&mut term, options.blitter, &mut notes);
    let bar = term.add_panel()?;
    let mut effects = effects::all();
    let mut effect = options
        .effect
        .as_deref()
        .and_then(|name| effects.iter().position(|effect| effect.name() == name))
        .unwrap_or(0);
    // The time of day in nanoseconds is as good a seed as any: a different order each run.
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0x9E37_79B9, |since| since.subsec_nanos());
    let mut auto = Auto::new(options.auto, seed);
    let deck = Deck {
        analyzer: Analyzer::new(audio.rate()),
        audio,
        clock,
        paused: false,
        volume: options.volume,
        loaded: None,
        lined_up: LinedUp::Nothing,
        began_at: 0.0,
    };
    notes.extend(start.said.iter().cloned());
    let places = Places::from_env();
    let tags = Tags::new(Arc::clone(&net));
    let mut player = Player::new(deck, tags, net, places, start.tracks, start.saved, notes);
    player.note_said(start.known);
    let lists = start.lists.len();
    for list in start.lists {
        player.read_list(list);
    }
    match lists {
        0 => {}
        1 => player.say("reading a playlist of YouTube".into()),
        _ => player.say(format!("reading {lists} playlists of YouTube")),
    }
    // The playlist is what the player shows. A visual shows from the start only when the
    // command line asked for one.
    player.visual = options.effect.is_some() || options.auto.is_some();
    player.shuffle = options.shuffle;
    player.looping = options.looping;
    if let Some(first) = player.first() {
        player.begin(first, options.start);
    }
    // What went wrong with finding the files is worth more than a file that was skipped.
    if !start.said.is_empty() {
        player.say(start.said.join("; "));
    }

    // The cover of the album lies behind the playlist while a file of it plays, unless the
    // command line said not.
    let mut covers = options.cover.then(Covers::new);
    let mut laid = Laid::default();
    let room_for_cover = |term: &Term| {
        let (cols, rows) = term.size();
        Room {
            cols,
            list: Frame::of(rows).list,
            cell_px: term.cell_pixels().unwrap_or(DEFAULT_CELL_PX),
            subpixels: blitter.subpixels(),
        }
    };

    let (sub_x, sub_y) = blitter.subpixels();
    let fresh_canvas = |term: &Term| {
        let (cols, rows) = term.size();
        Canvas::new((cols * sub_x) as usize, (rows * sub_y) as usize)
    };
    let pixel_aspect = |term: &Term| {
        let (cell_w, cell_h) = term.cell_pixels().unwrap_or(DEFAULT_CELL_PX);
        (cell_w as f32 / sub_x as f32) / (cell_h as f32 / sub_y as f32)
    };
    let mut canvas = fresh_canvas(&term);
    let mut rgba = vec![0u8; canvas.pixels().len() * 4];
    let mut sound_window = vec![0.0f32; player.deck.analyzer.input_len()];

    let period = Duration::from_secs_f64(1.0 / options.fps_cap.unwrap_or(DEFAULT_FPS));
    let mut pace = Pace::new();
    let mut show_pace = options.stats;
    let mut bar_pinned = false;
    let mut bar_until = Instant::now() + BAR_LINGER;
    let mut last_frame = Instant::now();
    let mut list_drawn = Instant::now();
    // The screen is drawn again when something on it has changed. A visual is drawn again
    // all the time while the sound plays, and while paused only when it has to start afresh.
    let mut stale = true;
    let mut afresh = false;

    'play: loop {
        let frame_start = Instant::now();
        while let Some(key) = term.poll() {
            match key {
                Key::Eof => break 'play,
                Key::Other => continue,
                Key::Focus(front) => {
                    player.focus(front);
                    continue;
                }
                Key::Resize => {
                    term.refresh()?;
                    canvas = fresh_canvas(&term);
                    rgba.resize(canvas.pixels().len() * 4, 0);
                    afresh = true;
                    stale = true;
                    continue;
                }
                _ => {}
            }
            // Whether the bar is up over a visual, before this key or this click brings
            // it up: a click on a bar that was not there was a click on the picture.
            let bar_up = bar_pinned || player.deck.paused || Instant::now() < bar_until;
            stale = true;
            bar_until = Instant::now() + BAR_LINGER;
            // The mouse is not a key, and the screens that take every key for their own
            // must not get it. What it did may come to the same as a key, though.
            let key = match key {
                Key::Mouse(mouse) => match player.mouse(mouse, term.size(), bar_up) {
                    Some(key) => key,
                    None => continue,
                },
                key => key,
            };
            // The browser has first say: the arrows that seek elsewhere go through the
            // folders there.
            let taken = player.help_key(key)
                || player.browser_key(key)
                || player.filter_key(key)
                || player.save_key(key)
                || player.address_key(key)
                || player.picker_key(key);
            if taken {
                continue;
            }
            match (key, player.at()) {
                // Keys that mean the same whatever is showing.
                (Key::Char('q' | 'Q'), _) => break 'play,
                (Key::Char('s' | 'S'), _) => player.toggle_shuffle(),
                (Key::Char('l' | 'L'), _) => player.change_looping(),
                (Key::Char(' '), _) => player.toggle(),
                (Key::Char('n' | 'N'), _) => {
                    player.next();
                }
                (Key::Char('p' | 'P'), _) => player.previous(),
                (Key::Left, _) => player.deck.seek_by(-SEEK_STEP),
                (Key::Right, _) => player.deck.seek_by(SEEK_STEP),
                (Key::Char('+' | '='), _) => player.deck.change_volume(true),
                (Key::Char('-' | '_'), _) => player.deck.change_volume(false),
                (Key::Char('?'), _) => player.help = Some(0),
                (Key::Tab, At::List) => {
                    player.visual = true;
                    afresh = true;
                    // The picture covers the playlist, but for a terminal with no room
                    // for a picture at all.
                    term.erase();
                }
                (Key::Tab | Key::Escape, At::Visual) => player.visual = false,

                (Key::Char('v' | 'V'), At::Visual) => {
                    effect = (effect + 1) % effects.len();
                    afresh = true;
                    auto.restart();
                }
                (Key::Char('a' | 'A'), At::Visual) => auto.toggle(),
                (Key::Up, At::Visual) => player.deck.change_volume(true),
                (Key::Down, At::Visual) => player.deck.change_volume(false),
                (Key::Char('i' | 'I'), At::Visual) => bar_pinned = !bar_pinned,
                (Key::Char('f' | 'F'), At::Visual) => show_pace = !show_pace,

                (Key::Up | Key::Char('k'), At::List) => player.step_cursor(false),
                (Key::Down | Key::Char('j'), At::List) => player.step_cursor(true),
                (Key::PageUp, At::List) => player.move_cursor(-(player.page as isize)),
                (Key::PageDown, At::List) => player.move_cursor(player.page as isize),
                (Key::Home | Key::Char('g'), At::List) => player.move_cursor(isize::MIN),
                (Key::End | Key::Char('G'), At::List) => player.move_cursor(isize::MAX),
                (Key::Enter, At::List) => player.enter(),
                (Key::Char('a'), At::List) => player.open_browser(),
                (Key::Char('d') | Key::Delete, At::List) => player.remove_under_cursor(),
                (Key::Char('J'), At::List) => player.shift_under_cursor(true),
                (Key::Char('K'), At::List) => player.shift_under_cursor(false),
                (Key::Char('z'), At::List) => player.step(true),
                (Key::Char('Z'), At::List) => player.step(false),
                (Key::Char('/'), At::List) => player.over = Over::Filter,
                (Key::Escape, At::List) => player.end_filter(),
                (Key::Char('u'), At::List) => player.ask_for_address(),
                (Key::Char('w'), At::List) => player.ask_for_name(),
                (Key::Char('o'), At::List) => player.open_picker(),
                _ => {}
            }
        }

        if player.collect_tags() {
            stale = true;
        }
        player.take_in();
        player.scrub_along();
        player.pull_along();
        player.follow();
        player.settle();
        match player.deck.audio.failure() {
            Some(Failure::Device(reason)) => {
                player
                    .notes
                    .push(format!("the sound device failed: {reason}"));
                break;
            }
            Some(Failure::NotFound(reason)) => player.lost_track(&reason),
            Some(Failure::NoSound) => player.give_up_on_playing(),
            None if player.deck.audio.ended() => player.ended(),
            None => player.heard(),
        }
        if player.take_changed() {
            stale = true;
            bar_until = Instant::now() + BAR_LINGER;
        }
        // The cover of the file that plays is wanted, and that of the file lined up behind
        // it, so that the picture goes over when the sound does.
        if let Some(covers) = &mut covers {
            let deck = &player.deck;
            let playing = deck.loaded.as_ref().map(|loaded| loaded.path.as_path());
            let next = match &deck.lined_up {
                LinedUp::File(next) => Some(next.path.as_path()),
                _ => None,
            };
            covers.collect();
            covers.want(playing, next, frame_start);
        }

        let step = frame_start.duration_since(last_frame);
        last_frame = frame_start;
        let paused = player.deck.paused;
        let at = player.at();
        match at {
            At::List
            | At::Browser
            | At::Filter
            | At::Save
            | At::Address
            | At::Picker
            | At::Help => {
                // The time in the bar moves on while a file plays. Behind the playlist the
                // cover changes when it has been read, and when the one before it has
                // stayed up long enough. Nothing else changes by itself.
                let moving = player.deck.loaded.is_some() && !paused;
                let on_playlist = matches!(at, At::List | At::Filter | At::Save | At::Address);
                let cover = covers
                    .as_ref()
                    .and_then(|covers| covers.showing(frame_start));
                let another_cover = on_playlist && !laid.holds(cover);
                if stale || another_cover || (moving && list_drawn.elapsed() >= LIST_PERIOD) {
                    match at {
                        At::Browser => draw_browser(&mut term, bar, &mut player),
                        At::Picker => draw_picker(&mut term, bar, &mut player),
                        At::Help => draw_help(&mut term, bar, &mut player),
                        _ => {
                            let cover = laid.lay(cover, room_for_cover(&term), views::GROUND);
                            draw_playlist(&mut term, bar, &mut player, cover, blitter);
                        }
                    }
                    term.render()?;
                    stale = false;
                    list_drawn = Instant::now();
                }
                thread::sleep(IDLE_POLL);
            }
            At::Visual => {
                if paused && !stale {
                    thread::sleep(IDLE_POLL);
                    continue;
                }
                let draw_start = Instant::now();
                if !paused || afresh {
                    // No time passes while paused: the visual is drawn as it stands.
                    let dt = if paused {
                        0.0
                    } else {
                        step.as_secs_f32().min(MAX_STEP)
                    };
                    afresh = false;
                    match player.deck.clock.now() {
                        Some(now) => player.deck.audio.window(now + LOOKAHEAD, &mut sound_window),
                        None => sound_window.fill(0.0),
                    }
                    let sound = player.deck.analyzer.update(&sound_window, dt);
                    if auto.due(dt, sound.beats) {
                        effect = auto.pick(effect, effects.len());
                        auto.restart();
                    }
                    let scene = Scene {
                        dt,
                        sound,
                        pixel_aspect: pixel_aspect(&term),
                    };
                    effects[effect].draw(&mut canvas, &scene);
                }

                canvas.write_rgba(&mut rgba);
                let (width, height) = (canvas.width() as u32, canvas.height() as u32);
                if width > 0 && height > 0 {
                    term.blit(&rgba, width, height, 0, 0, blitter)?;
                }
                if bar_pinned || paused || Instant::now() < bar_until {
                    let mut visual = effects[effect].name().to_string();
                    if auto.on {
                        visual += " auto";
                    }
                    let details = visual_details(&player, &visual);
                    views::draw_bar(&mut term, bar, &player.deck.bar(&details));
                } else {
                    term.hide_panel(bar);
                }
                if show_pace {
                    term.put_text(0, 0, &pace.line);
                }
                term.render()?;
                stale = false;
                if !paused {
                    pace.count(draw_start.elapsed(), step);
                }
                if let Some(rest) = period.checked_sub(frame_start.elapsed()) {
                    thread::sleep(rest);
                }
            }
        }
    }

    let sound = player.deck.audio.summary();
    let terminal = term.size();
    drop(term); // restore the terminal before anything is printed
    // A browser that is still up has a folder to be remembered.
    player.close_browser();
    let mut notes = player.notes;
    if player.skipped > SKIPS_NAMED {
        let more = count_of(player.skipped - SKIPS_NAMED, "more file");
        notes.push(format!("skipped {more}"));
    }
    Ok(Report {
        started: player.heard.len(),
        frames: pace.frames,
        playing: pace.playing,
        draw_total: pace.draw_total,
        draw_worst: pace.draw_worst,
        blitter,
        picture: (canvas.width(), canvas.height()),
        terminal,
        sound,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::testing::Scratch;
    use std::fs;
    use std::sync::Arc;

    /// Tags made up from the name of a file: it is called by its name in capitals and is a
    /// hundred seconds long, unless the name starts with `bad`: that one cannot be played.
    /// One whose name starts with `endless` does not say how long it is.
    fn made_up(path: &Path) -> Tag {
        let name = tags::stem(path);
        if name.starts_with("bad") {
            return Tag::Bad("it is bad".into());
        }
        Tag::Sound {
            title: Some(name.to_uppercase()),
            duration: (!name.starts_with("endless")).then_some(100.0),
        }
    }

    /// A player with files of these names in its playlist, and nothing playing. It has
    /// no sound and reads no files. The tags of a file are made up when it is played.
    fn player(names: &[&str]) -> Player {
        let audio = Audio::open_deaf();
        let deck = Deck {
            analyzer: Analyzer::new(audio.rate()),
            audio,
            clock: Clock::new(),
            paused: false,
            volume: 100,
            loaded: None,
            lined_up: LinedUp::Nothing,
            began_at: 0.0,
        };
        let tracks = names
            .iter()
            .map(|name| PathBuf::from(format!("/m/{name}.mp3")))
            .collect();
        let tags = Tags::reading_with(Arc::new(made_up), 0);
        let net = Arc::new(net::testing::unasked());
        Player::new(deck, tags, net, Places::default(), tracks, None, Vec::new())
    }

    /// The title of the file that is loaded.
    fn loaded(player: &Player) -> Option<&str> {
        player
            .deck
            .loaded
            .as_ref()
            .map(|loaded| loaded.title.as_str())
    }

    fn news(player: &Player) -> Option<&str> {
        player.news.as_ref().map(|(news, _)| news.as_str())
    }

    /// The title of the file that is lined up to follow the loaded one.
    fn lined_up(player: &Player) -> Option<&str> {
        match &player.deck.lined_up {
            LinedUp::File(next) => Some(next.title.as_str()),
            _ => None,
        }
    }

    /// Have the tags of every file in the playlist in, as the readers would by and by.
    fn read_tags(player: &mut Player) {
        for path in player.list.tracks().to_vec() {
            player.tags.get_now(&path);
        }
    }

    /// A player with these files and their tags, in which the first has played for 96 of
    /// its 100 seconds.
    fn near_the_end(names: &[&str]) -> Player {
        let mut player = player(names);
        read_tags(&mut player);
        player.play(0);
        player.deck.clock.seek(96.0);
        player
    }

    #[test]
    fn the_first_file_that_will_play_is_the_one_that_starts() {
        let mut player = player(&["bad1", "bad2", "c", "d"]);
        assert!(player.start_at(0, 0.0));
        assert_eq!(player.list.playing(), Some(2));
        assert_eq!(loaded(&player), Some("C"));
        assert_eq!(player.scroll.cursor, 2, "the cursor is not on what plays");
        assert_eq!(player.heard.len(), 1);
        // The two that would not play are noted for the report, and the last is on screen.
        assert_eq!(player.skipped, 2);
        assert_eq!(
            player.notes,
            [
                "skipped /m/bad1.mp3: it is bad",
                "skipped /m/bad2.mp3: it is bad"
            ]
        );
        assert_eq!(news(&player), Some("cannot play bad2.mp3: it is bad"));
    }

    #[test]
    fn an_empty_playlist_plays_nothing_whatever_is_pressed() {
        let mut player = player(&[]);
        assert!(!player.start_at(0, 0.0));
        player.toggle();
        player.play(0);
        player.previous();
        player.move_cursor(1);
        assert!(!player.next());
        player.go_on();
        assert_eq!(player.list.playing(), None);
        assert_eq!(loaded(&player), None);
        assert!(!player.deck.paused);
        assert_eq!(player.scroll.cursor, 0);
        assert_eq!(player.summary(), "");
        assert_eq!(player.deck.position(), 0.0);
    }

    #[test]
    fn the_space_bar_starts_the_sound_and_stops_it() {
        let mut player = player(&["a", "bad", "c"]);
        // With nothing loaded it starts what the cursor is on, or the next that will play.
        player.move_cursor(1);
        player.toggle();
        assert_eq!(player.list.playing(), Some(2));
        assert!(!player.deck.paused);
        player.toggle();
        assert!(player.deck.paused);
        assert_eq!(player.list.playing(), Some(2), "a pause unloaded the file");
        player.toggle();
        assert!(!player.deck.paused);
    }

    #[test]
    fn enter_plays_the_file_under_the_cursor_and_ends_a_pause() {
        let mut player = player(&["a", "b", "bad", "d"]);
        player.play(0);
        player.toggle();
        assert!(player.deck.paused);
        player.play(3);
        assert_eq!(loaded(&player), Some("D"));
        assert!(!player.deck.paused, "it was asked to play and stays paused");
        // A file that will not play leaves what was playing alone, and is not passed over
        // for the one after it: it was this one that was asked for.
        player.toggle();
        player.play(2);
        assert_eq!(player.list.playing(), Some(3));
        assert_eq!(loaded(&player), Some("D"));
        assert!(player.deck.paused);
        assert_eq!(news(&player), Some("cannot play bad.mp3: it is bad"));
    }

    #[test]
    fn the_cursor_goes_along_with_what_plays_only_while_it_is_on_it() {
        let mut player = player(&["a", "b", "c", "d", "e"]);
        player.start_at(0, 0.0);
        assert!(player.next());
        assert_eq!((player.list.playing(), player.scroll.cursor), (Some(1), 1));
        // Once the cursor has been moved off the file that plays, it stays where it was put.
        player.move_cursor(3);
        assert!(player.next());
        assert_eq!((player.list.playing(), player.scroll.cursor), (Some(2), 4));
        // Put back on it, it goes along again.
        player.move_cursor(-2);
        player.previous();
        assert_eq!((player.list.playing(), player.scroll.cursor), (Some(1), 1));
    }

    #[test]
    fn next_passes_over_what_will_not_play_and_stays_put_at_the_end() {
        let mut player = player(&["a", "bad", "c", "bad too"]);
        player.start_at(0, 0.0);
        assert!(player.next());
        assert_eq!(loaded(&player), Some("C"));
        assert!(!player.next(), "there is nothing after it that plays");
        assert_eq!(loaded(&player), Some("C"));
        assert_eq!(player.list.playing(), Some(2));
    }

    #[test]
    fn going_back_restarts_a_file_that_is_well_under_way() {
        let mut player = player(&["a", "bad", "c"]);
        player.play(2);
        // Near the start of a file, back means the file before, here over one that is bad.
        player.previous();
        assert_eq!(loaded(&player), Some("A"));
        // Further in, it means the start of this one.
        player.deck.clock.seek(50.0);
        assert!(player.deck.position() >= 50.0);
        player.previous();
        assert_eq!(loaded(&player), Some("A"));
        assert!(player.deck.position() < 1.0);
        // There is nothing before the first file, so that starts again too.
        player.deck.clock.seek(2.0);
        player.previous();
        assert_eq!(loaded(&player), Some("A"));
        assert!(player.deck.position() < 1.0);
    }

    #[test]
    fn seeking_stays_inside_the_file() {
        let mut player = player(&["a"]);
        player.play(0);
        player.deck.seek_by(30.0);
        let position = player.deck.position();
        assert!((30.0..31.0).contains(&position), "at {position}");
        // Not into the last second: that would be the end of the file by a slow route.
        player.deck.seek_by(1000.0);
        let position = player.deck.position();
        assert!((99.0..100.0).contains(&position), "at {position}");
        player.deck.seek_by(-1000.0);
        assert!(player.deck.position() < 1.0);
        // With nothing loaded there is nothing to seek in.
        player.stop();
        player.deck.seek_by(10.0);
        assert_eq!(player.deck.position(), 0.0);
    }

    #[test]
    fn a_list_that_is_played_through_stops_with_the_cursor_back_at_the_top() {
        let mut player = player(&["a", "b"]);
        player.play(1);
        player.toggle();
        player.go_on();
        assert_eq!(player.list.playing(), None);
        assert_eq!(loaded(&player), None);
        assert!(!player.deck.paused, "there is nothing left to hold");
        assert_eq!(player.scroll.cursor, 0);
        // The space bar then starts it all again.
        player.toggle();
        assert_eq!(loaded(&player), Some("A"));

        // A cursor that was somewhere else stays there.
        let mut player = self::player(&["a", "b", "c"]);
        player.play(2);
        player.move_cursor(-1);
        player.go_on();
        assert_eq!(player.list.playing(), None);
        assert_eq!(player.scroll.cursor, 1);
    }

    #[test]
    fn a_file_that_turns_out_to_have_no_sound_is_remembered_as_bad() {
        let mut player = player(&["a", "b"]);
        player.start_at(0, 0.0);
        player.give_up_on_playing();
        assert_eq!(loaded(&player), Some("B"));
        let reason = "ffmpeg found no sound to decode";
        assert_eq!(player.tags.bad(Path::new("/m/a.mp3")), Some(reason));
        assert_eq!(player.notes, [format!("skipped /m/a.mp3: {reason}")]);
        // It is not tried again.
        player.previous();
        assert_eq!(loaded(&player), Some("B"));
        // When it was the last one, the playing stops.
        player.give_up_on_playing();
        assert_eq!(player.list.playing(), None);
        assert_eq!(player.skipped, 3);
    }

    const ZOO: &str = "https://www.youtube.com/watch?v=jNQXAC9IVRw";
    const RICK: &str = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
    const LOFI: &str = "https://www.youtube.com/watch?v=rFZHOHl-L8A";
    const GONE: &str = "https://www.youtube.com/watch?v=aaaaaaaaaaa";

    /// What a site answers when asked about these four: two films, a stream that is sent
    /// as it happens, and one that is not there.
    fn site(address: &str) -> std::result::Result<String, String> {
        match address {
            ZOO => Ok(net::testing::track("Me at the zoo", 19)),
            RICK => Ok(net::testing::track("Never Gonna Give You Up", 213)),
            LOFI => Ok(net::testing::track("lofi radio", 0).replace(
                r#""is_live": false, "live_status": "not_live""#,
                r#""is_live": true, "live_status": "is_live""#,
            )),
            _ => Err("ERROR: [youtube] aaaaaaaaaaa: This video is unavailable".into()),
        }
    }

    /// A player with these places in its playlist, as they stand: paths of files, and
    /// addresses of tracks on the net, which `net` is asked about.
    fn player_of(places: &[&str], net: Net) -> Player {
        let mut player = player(&[]);
        player.net = Arc::new(net);
        player.list = Playlist::new(places.iter().map(PathBuf::from).collect(), None);
        player
    }

    /// As the sound engine would by now: ask the site where the sound of the loaded
    /// track is.
    fn ask_the_site(player: &Player) {
        let loaded = player.deck.loaded.as_ref().expect("something is loaded");
        let address = net::address_of(&loaded.path).expect("a track on the net");
        let _ = player.net.stream(&address, &|| true);
    }

    fn far(player: &Player) -> &Far {
        let loaded = player.deck.loaded.as_ref().expect("something is loaded");
        loaded.far.as_ref().expect("a track on the net")
    }

    #[test]
    fn a_track_on_the_net_starts_at_once_and_is_called_by_its_address_until_the_site_answers() {
        let mut player = player_of(&[ZOO, "/m/b.mp3"], net::testing::answering(site));
        player.play(0);
        // Nobody was asked on the way: asking takes seconds, and this is the thread that
        // draws.
        assert_eq!(loaded(&player), Some("youtube.com/watch?v=jNQXAC9IVRw"));
        assert_eq!(player.tags.get(Path::new(ZOO)), None);
        assert_eq!(player.list.playing(), Some(0));
        assert_eq!(
            news(&player),
            Some("asking YouTube for youtube.com/watch?v=jNQXAC9IVRw")
        );
        let unsettled = player.deck.loaded.as_ref().unwrap();
        assert_eq!(unsettled.duration, None);
        assert!(!far(&player).settled);
        // With nothing known yet, there is nothing to take in.
        player.settle();
        assert_eq!(loaded(&player), Some("youtube.com/watch?v=jNQXAC9IVRw"));

        ask_the_site(&player);
        player.settle();
        assert_eq!(loaded(&player), Some("Me at the zoo"));
        assert_eq!(player.deck.loaded.as_ref().unwrap().duration, Some(19.0));
        assert!(far(&player).settled);
        // The playlist says the same.
        assert_eq!(player.tags.title(Path::new(ZOO)), "Me at the zoo");
        assert_eq!(player.tags.duration(Path::new(ZOO)), Some(19.0));
        // A file is still what it was, and has nothing to settle.
        player.play(1);
        assert_eq!(loaded(&player), Some("B"));
        assert!(player.deck.loaded.as_ref().unwrap().far.is_none());
        player.settle();
        assert_eq!(loaded(&player), Some("B"));
    }

    #[test]
    fn a_track_on_the_net_stands_where_it_was_started_until_its_first_sound_is_heard() {
        let mut player = player_of(&[RICK, "/m/b.mp3"], net::testing::answering(site));
        player.play(0);
        // Nothing of it has reached the sound device: where its sound is has still to be
        // asked. The clock runs meanwhile, with nothing to keep it, and is not gone by.
        player.deck.audio.pretend_begun(false);
        player.deck.clock.seek(7.0);
        assert!(player.deck.waiting());
        assert_eq!(player.deck.position(), 0.0);
        assert!(player.deck.bar("").waiting);
        // Held, it stands there too, and is marked as held.
        player.toggle();
        assert!(player.deck.waiting() && player.deck.bar("").paused);
        player.toggle();
        // The same after it has gone to another place, until there is sound from there.
        player.deck.audio.pretend_begun(true);
        assert!(!player.deck.waiting());
        assert!(player.deck.position() >= 7.0);
        player.deck.seek_to(90.0);
        player.deck.audio.pretend_begun(false);
        player.deck.clock.seek(95.0);
        assert!(player.deck.waiting());
        assert_eq!(player.deck.position(), 90.0);
        player.deck.audio.pretend_begun(true);
        assert!(!player.deck.bar("").waiting);
        assert!(player.deck.position() >= 95.0);

        // A file is never waited for in that way: its first sound is there in no time.
        player.play(1);
        player.deck.audio.pretend_begun(false);
        player.deck.clock.seek(3.0);
        assert!(!player.deck.waiting());
        assert!(player.deck.position() >= 3.0);
        // And with nothing loaded there is nothing to wait for.
        player.stop();
        assert!(!player.deck.waiting());
    }

    #[test]
    fn what_a_playlist_said_of_a_track_stands_until_the_site_says_otherwise() {
        let mut player = player_of(&[ZOO, RICK], net::testing::answering(site));
        player.note_said(vec![
            (
                PathBuf::from(ZOO),
                "At the zoo, as a list had it".into(),
                Some(20.0),
            ),
            (PathBuf::from(RICK), "Rick".into(), None),
        ]);
        assert_eq!(
            player.tags.title(Path::new(ZOO)),
            "At the zoo, as a list had it"
        );
        assert_eq!(player.summary(), "2 files", "one of them has no length yet");
        player.play(0);
        assert_eq!(loaded(&player), Some("At the zoo, as a list had it"));
        assert_eq!(player.deck.loaded.as_ref().unwrap().duration, Some(20.0));
        assert_eq!(
            news(&player),
            Some("asking YouTube for At the zoo, as a list had it")
        );
        ask_the_site(&player);
        player.settle();
        assert_eq!(loaded(&player), Some("Me at the zoo"));
        assert_eq!(player.deck.loaded.as_ref().unwrap().duration, Some(19.0));

        // A track whose stream is at hand starts as a file does, with nothing said.
        player.news = None;
        player.play(0);
        assert_eq!(loaded(&player), Some("Me at the zoo"));
        assert_eq!(news(&player), None);
    }

    #[test]
    fn a_title_that_comes_in_from_the_site_is_one_the_filter_can_be_waiting_for() {
        let mut player = player_of(&[ZOO, RICK], net::testing::answering(site));
        player.play(0);
        type_filter(&mut player, "zoo");
        assert_eq!(player.rows(), 0, "its address has no zoo in it");
        ask_the_site(&player);
        player.settle();
        assert_eq!(player.rows(), 1);
    }

    #[test]
    fn a_track_that_cannot_be_found_is_marked_and_the_next_one_plays() {
        let mut player = player_of(&[GONE, "/m/b.mp3"], net::testing::answering(site));
        player.play(0);
        assert_eq!(player.heard.len(), 1);
        player.deck.audio.pretend_lost("this video is unavailable");
        let Some(Failure::NotFound(reason)) = player.deck.audio.failure() else {
            panic!("the sound engine did not say that it was not found");
        };
        player.lost_track(&reason);
        assert_eq!(loaded(&player), Some("B"));
        assert_eq!(
            player.tags.bad(Path::new(GONE)),
            Some("this video is unavailable")
        );
        assert_eq!(
            player.notes,
            [format!("skipped {GONE}: this video is unavailable")]
        );
        // Nothing of it was heard, and it is not counted among what played.
        assert!(!player.heard.contains(Path::new(GONE)));
        assert_eq!(player.lost, 1);
        // Something is heard now, and that is the end of the row.
        player.heard();
        assert_eq!(player.lost, 0);

        // It is passed over like any file that will not play.
        player.previous();
        assert_eq!(loaded(&player), Some("B"));
        // Asked for outright, it is tried again: the site may have it now.
        player.play(0);
        assert_eq!(loaded(&player), Some("youtube.com/watch?v=aaaaaaaaaaa"));
        assert_eq!(player.tags.get(Path::new(GONE)), None);
    }

    #[test]
    fn several_in_a_row_that_cannot_be_had_stop_the_playing() {
        let places = [GONE, ZOO, RICK, LOFI, "/m/after.mp3"];
        let mut player = player_of(&places, net::testing::unasked());
        player.play(0);
        for lost in 1..LOST_IN_A_ROW {
            player.deck.audio.pretend_lost("the net cannot be reached");
            player.lost_track("the net cannot be reached");
            assert_eq!(player.lost, lost);
            assert_eq!(player.list.playing(), Some(lost), "it went on to the next");
        }
        player.deck.audio.pretend_lost("the net cannot be reached");
        player.lost_track("the net cannot be reached");
        // The playing stops there. It does not go on to ask about the rest.
        assert_eq!(player.list.playing(), None);
        assert!(player.deck.loaded.is_none());
        assert_eq!(
            news(&player),
            Some(
                "stopped: 3 in a row could not be had from the net, the last because the net \
                 cannot be reached"
            )
        );
        assert_eq!(
            player.tags.get(Path::new(LOFI)),
            None,
            "the fourth was tried"
        );
        assert_eq!(player.lost, 0);
        assert!(player.heard.is_empty());
        // Each of the three says why, and each is tried again when it is asked for.
        for place in &places[..LOST_IN_A_ROW] {
            assert_eq!(
                player.tags.bad(Path::new(place)),
                Some("the net cannot be reached")
            );
        }
        player.play(1);
        assert_eq!(player.list.playing(), Some(1));
        assert_eq!(player.tags.get(Path::new(ZOO)), None);
    }

    #[test]
    fn a_net_that_was_down_is_held_against_no_track() {
        let places = [ZOO, RICK, LOFI, GONE, "/m/after.mp3"];
        let mut player = player_of(&places, net::testing::unasked());
        // As the playlist would have it by now: every track on screen was asked about,
        // and of none could anything be found out.
        for place in &places[..4] {
            player.tags.set_bad(Path::new(place), net::UNREACHED.into());
        }
        player.play(0);
        assert_eq!(player.list.playing(), Some(0), "it was not tried");
        for lost in 1..LOST_IN_A_ROW {
            player.deck.audio.pretend_lost(net::UNREACHED);
            player.lost_track(net::UNREACHED);
            // The next one is tried in its turn, though the same is said of it.
            assert_eq!(player.list.playing(), Some(lost));
        }
        player.deck.audio.pretend_lost(net::UNREACHED);
        player.lost_track(net::UNREACHED);
        assert_eq!(player.list.playing(), None, "it went on asking");
        // With the net back, the space bar starts where the cursor is, and what comes
        // after plays in its turn, with nothing to be done about each.
        player.net = Arc::new(net::testing::answering(site));
        player.scroll.cursor = 0;
        player.toggle();
        assert_eq!(player.list.playing(), Some(0));
        ask_the_site(&player);
        player.settle();
        assert_eq!(loaded(&player), Some("Me at the zoo"));
        assert!(player.next());
        assert_eq!(player.list.playing(), Some(1));
        // Any other reason is one against the track itself, and that one is passed over.
        player
            .tags
            .set_bad(Path::new(LOFI), "this video is unavailable".into());
        assert!(player.next());
        assert_eq!(player.list.playing(), Some(3));
    }

    #[test]
    fn a_stream_that_gives_no_sound_is_asked_for_anew_before_the_track_is_given_up() {
        let mut player = player_of(&[ZOO, "/m/b.mp3"], net::testing::answering(site));
        player.play(0);
        ask_the_site(&player);
        player.settle();
        let zoo = net::address_of(Path::new(ZOO)).unwrap();
        assert!(player.net.ready(&zoo));
        // The stream that was at hand gave nothing: it is forgotten, and the track is
        // started again, as often as that is tried.
        for again in 1..=TRIES {
            player.give_up_on_playing();
            assert_eq!(loaded(&player), Some("Me at the zoo"));
            assert_eq!(far(&player).again, again);
            assert!(
                !player.net.ready(&zoo),
                "the stream that gave nothing was kept"
            );
            assert_eq!(player.tags.bad(Path::new(ZOO)), None);
            ask_the_site(&player);
        }
        player.give_up_on_playing();
        assert_eq!(loaded(&player), Some("B"));
        assert_eq!(
            player.tags.bad(Path::new(ZOO)),
            Some("its stream gives no sound")
        );
        assert_eq!(player.lost, 1);
    }

    #[test]
    fn a_stream_that_gives_out_after_a_seek_is_taken_up_at_the_same_place() {
        let mut player = player_of(&[RICK, "/m/b.mp3"], net::testing::answering(site));
        player.play(0);
        ask_the_site(&player);
        player.settle();
        player.deck.seek_to(120.0);
        assert_eq!(player.deck.began_at, 120.0);
        // The stream it had gives nothing there: it has run out, as likely as not, since
        // it was asked for. One that is asked for anew is tried.
        player.give_up_on_playing();
        assert_eq!(loaded(&player), Some("Never Gonna Give You Up"));
        assert_eq!(player.deck.began_at, 120.0);
        assert_eq!(far(&player).again, 1);
        // That one has nothing there either: then there is no sound that far into the
        // video. The track is over, and nothing is held against it.
        player.give_up_on_playing();
        assert_eq!(loaded(&player), Some("B"));
        assert_eq!(player.tags.bad(Path::new(RICK)), None);
        assert_eq!(player.lost, 0);
        assert_eq!(player.skipped, 0);
    }

    #[test]
    fn a_track_whose_sound_is_shorter_than_the_site_says_is_over_where_the_sound_ends() {
        let mut player = player_of(&[RICK, "/m/b.mp3"], net::testing::answering(site));
        player.play(0);
        ask_the_site(&player);
        player.settle();
        // The sound ends at 3:00 of what the site says are 3:33. It looks cut off, and
        // is started again there, with a stream asked for anew.
        player.deck.clock.seek(180.0);
        player.ended();
        assert_eq!(loaded(&player), Some("Never Gonna Give You Up"));
        assert_eq!(far(&player).again, 1);
        // There is nothing more of it, and the next file plays. The site is not asked
        // again, and the track is as good as it was.
        ask_the_site(&player);
        let rick = net::address_of(Path::new(RICK)).unwrap();
        assert!(player.net.ready(&rick));
        player.give_up_on_playing();
        assert_eq!(loaded(&player), Some("B"));
        assert!(
            player.net.ready(&rick),
            "its stream was thrown away once more"
        );
        assert_eq!(player.tags.bad(Path::new(RICK)), None);
    }

    #[test]
    fn a_track_that_is_cut_off_before_its_end_is_taken_up_where_it_stopped() {
        let mut player = player_of(&[RICK, "/m/b.mp3"], net::testing::answering(site));
        player.play(0);
        ask_the_site(&player);
        player.settle();
        // The stream gave out at 1:40 of 3:33.
        player.deck.clock.seek(100.0);
        player.ended();
        assert_eq!(loaded(&player), Some("Never Gonna Give You Up"));
        assert!(
            (player.deck.began_at - 100.0).abs() < 0.5,
            "{}",
            player.deck.began_at
        );
        assert_eq!(far(&player).again, 1);
        // Once it has played on for a while, the next time counts as the first again.
        player.heard();
        assert_eq!(far(&player).again, 1, "it has not played for long yet");
        player.deck.clock.seek(100.0 + STEADY + 1.0);
        player.heard();
        assert_eq!(far(&player).again, 0);
        // At its end, give or take what the site was out by, it is over.
        player.deck.clock.seek(213.0 - CUT_SHORT + 1.0);
        player.ended();
        assert_eq!(loaded(&player), Some("B"));
    }

    #[test]
    fn a_track_that_keeps_being_cut_off_is_given_up_and_the_next_plays() {
        let mut player = player_of(&[RICK, "/m/b.mp3"], net::testing::answering(site));
        player.play(0);
        ask_the_site(&player);
        player.settle();
        for _ in 0..TRIES {
            player.deck.clock.seek(50.0);
            player.ended();
            assert_eq!(loaded(&player), Some("Never Gonna Give You Up"));
        }
        player.deck.clock.seek(50.0);
        player.ended();
        assert_eq!(loaded(&player), Some("B"));
        // Nothing is held against it: what there was of it played.
        assert_eq!(player.tags.bad(Path::new(RICK)), None);
    }

    #[test]
    fn a_file_that_ends_early_is_over_whatever_its_tags_said() {
        let mut player = player(&["a", "b"]);
        read_tags(&mut player);
        player.play(0);
        player.deck.clock.seek(10.0);
        player.ended();
        assert_eq!(loaded(&player), Some("B"));
        // And a track whose length is not known yet has nothing to be short of.
        let mut player = player_of(&[ZOO, "/m/b.mp3"], net::testing::unasked());
        player.play(0);
        player.ended();
        assert_eq!(loaded(&player), Some("B"));
    }

    #[test]
    fn what_is_sent_as_it_happens_has_no_other_place_and_is_taken_up_when_it_gives_out() {
        let over = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let net = {
            let over = Arc::clone(&over);
            net::testing::answering(move |address| {
                match over.load(std::sync::atomic::Ordering::SeqCst) {
                    // What is there once it is over: a recording, hours long.
                    true => Ok(net::testing::track("lofi radio", 40_000)),
                    false => site(address),
                }
            })
        };
        let mut player = player_of(&[LOFI, "/m/b.mp3"], net);
        player.play(0);
        ask_the_site(&player);
        player.settle();
        assert!(far(&player).live);
        assert_eq!(player.deck.loaded.as_ref().unwrap().duration, None);
        // The arrows and the mouse on the bar go nowhere in it.
        player.deck.clock.seek(600.0);
        player.deck.seek_by(-SEEK_STEP);
        assert_eq!(player.deck.began_at, 0.0);
        assert!(player.deck.position() >= 600.0);
        assert_eq!(player.place_at(10, 100), None);

        // Its stream gives out after some hours: it is asked for anew, and what it is as
        // well.
        player.ended();
        assert_eq!(loaded(&player), Some("lofi radio"));
        assert!(!far(&player).settled);
        ask_the_site(&player);
        player.settle();
        assert!(far(&player).live && far(&player).settled);
        // The next time, it is no longer being sent: it is over, and the next file plays.
        player.heard();
        player.deck.clock.seek(STEADY + 1.0);
        player.heard();
        over.store(true, std::sync::atomic::Ordering::SeqCst);
        player.ended();
        assert_eq!(loaded(&player), Some("lofi radio"));
        ask_the_site(&player);
        player.settle();
        assert_eq!(loaded(&player), Some("B"));
    }

    #[test]
    fn the_track_that_comes_next_is_asked_about_before_its_turn() {
        let mut player = player_of(&["/m/a.mp3", ZOO], net::testing::answering(site));
        player.play(0);
        let zoo = net::address_of(Path::new(ZOO)).unwrap();
        assert!(!player.net.ready(&zoo));
        player.follow();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !player.net.ready(&zoo) {
            assert!(
                Instant::now() < deadline,
                "the next track was never asked about"
            );
            thread::sleep(Duration::from_millis(2));
        }
        // And what it is called is asked for with the rest of what the playlist wants.
        assert_eq!(player.tags.asked_next(), Some(Path::new(ZOO)));
    }

    const CHILL: &str = "https://www.youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w";

    /// A net that knows one playlist, with three videos in it and one that is private.
    fn net_with_a_playlist() -> Net {
        net::testing::listing(|address| match address {
            CHILL => Ok(vec![
                net::testing::listed("wOMwO5T3yT4", "SPACE TRIP", 2247),
                r#"{"id": "privatevid1", "title": "[Private video]", "ie_key": "Youtube"}"#.into(),
                net::testing::listed("GBUCmMxmup0", "LONG NIGHTS", 2625),
                net::testing::listed("WI4-HUn8dFc", "SPACE TRIP II", 2756),
            ]),
            a if a.ends_with("list=PLempty") => Ok(Vec::new()),
            _ => Err("ERROR: [youtube:tab] PLgone: The playlist does not exist.".into()),
        })
    }

    /// Take in what the playlists that are being read hand over, until all of them have
    /// been read to their ends.
    fn read_to_the_end(player: &mut Player) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !player.reading.is_empty() {
            assert!(
                Instant::now() < deadline,
                "a playlist was never read to its end"
            );
            player.take_in();
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn type_address(player: &mut Player, address: &str) {
        for letter in address.chars() {
            assert!(player.address_key(Key::Char(letter)));
        }
    }

    fn typed_address(player: &Player) -> Option<&str> {
        match &player.over {
            Over::Address(typed) => Some(typed),
            _ => None,
        }
    }

    #[test]
    fn an_address_that_is_typed_adds_the_video_it_leads_to() {
        let mut player = player_of(&["/m/a.mp3"], net::testing::answering(site));
        player.play(0);
        assert!(
            !player.address_key(Key::Char('x')),
            "nothing is being typed yet"
        );
        player.ask_for_address();
        assert_eq!(player.at(), At::Address);
        assert_eq!(player.address_hint(""), ADDRESS_WANTED);
        // Every key is a letter of it here, the ones that do something elsewhere too.
        type_address(&mut player, "youtu.be/jNQXAC9IVRw?si=q n p");
        assert_eq!(
            typed_address(&player),
            Some("youtu.be/jNQXAC9IVRw?si=q n p")
        );
        assert_eq!(loaded(&player), Some("A"));
        for _ in " n p".chars() {
            assert!(player.address_key(Key::Backspace));
        }
        assert_eq!(
            player.address_hint(typed_address(&player).unwrap()),
            "a video of YouTube"
        );
        assert!(player.address_key(Key::Enter));
        assert_eq!(player.at(), At::List);
        // It is at the end of the playlist, written the one way, with the cursor on it,
        // and what was playing plays on.
        assert_eq!(player.list.get(1), Some(Path::new(ZOO)));
        assert_eq!(player.scroll.cursor, 1);
        assert_eq!(loaded(&player), Some("A"));
        assert_eq!(news(&player), Some("added 1 file"));
        assert!(player.list.changed() || player.list.saved().is_none());

        // With nothing playing, it starts.
        let mut player = player_of(&[], net::testing::answering(site));
        player.ask_for_address();
        type_address(&mut player, RICK);
        assert!(player.address_key(Key::Enter));
        assert_eq!(player.list.playing(), Some(0));
        assert_eq!(player.deck.loaded.as_ref().unwrap().path, Path::new(RICK));
    }

    #[test]
    fn an_address_that_will_not_do_is_not_added_and_says_why() {
        let mut player = player_of(&["/m/a.mp3"], net::testing::unasked());
        for (typed, why) in [
            ("song.mp3", "that is no address of YouTube"),
            ("/music/song.mp3", "that is no address of YouTube"),
            (
                "https://example.com/a.mp3",
                "edm plays from YouTube, and from nowhere else on the net",
            ),
            (
                "https://www.youtube.com/@jawed",
                "it names neither a video nor a playlist of YouTube",
            ),
            (
                "https://youtu.be/short",
                "that is not what YouTube calls a video",
            ),
            (
                "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
                "edm does not play from Spotify yet",
            ),
            // One that will do, and one after it that will not.
            (
                "youtu.be/jNQXAC9IVRw song.mp3",
                "that is no address of YouTube",
            ),
        ] {
            player.ask_for_address();
            type_address(&mut player, typed);
            assert_eq!(player.address_hint(typed), why, "{typed}");
            // Enter leaves the typing as it is, with the reason beside it.
            assert!(player.address_key(Key::Enter));
            assert_eq!(typed_address(&player), Some(typed));
            assert_eq!(player.list.len(), 1, "{typed}");
            // Escape leaves without adding anything.
            assert!(player.address_key(Key::Escape));
            assert_eq!(player.at(), At::List);
            assert_eq!(player.list.len(), 1);
        }
        // Enter on nothing at all is a way out too.
        player.ask_for_address();
        type_address(&mut player, "   ");
        assert!(player.address_key(Key::Enter));
        assert_eq!(player.at(), At::List);
        assert_eq!(news(&player), None);
        // The other keys do nothing while it is typed, and the mouse has no say in it.
        player.ask_for_address();
        assert!(player.address_key(Key::Up));
        assert!(player.address_key(Key::Tab));
        click(&mut player, 2);
        assert_eq!(player.at(), At::Address);
        assert_eq!(player.list.playing(), None);
    }

    #[test]
    fn with_no_yt_dlp_an_address_that_is_typed_adds_nothing_and_says_why() {
        let mut player = player_of(&["/m/a.mp3"], net::testing::with_nobody_to_ask());
        player.ask_for_address();
        type_address(&mut player, &format!("{ZOO} {CHILL}"));
        assert!(player.address_key(Key::Enter));
        assert_eq!(player.at(), At::List);
        assert_eq!(player.list.len(), 1);
        assert!(player.reading.is_empty());
        assert_eq!(
            news(&player),
            Some("yt-dlp is not installed, and it is what finds the sound of YouTube")
        );
    }

    #[test]
    fn several_addresses_typed_at_once_are_all_added() {
        let mut player = player_of(&[], net_with_a_playlist());
        player.ask_for_address();
        let typed = format!("  {ZOO}   youtu.be/dQw4w9WgXcQ {CHILL}\t");
        type_address(&mut player, &typed);
        assert_eq!(player.address_hint(&typed), "3 addresses of YouTube");
        assert!(player.address_key(Key::Enter));
        assert_eq!(
            news(&player),
            Some("added 2 files; reading a playlist of YouTube")
        );
        assert_eq!(
            player.list.tracks(),
            [PathBuf::from(ZOO), PathBuf::from(RICK)]
        );
        assert_eq!(player.reading.len(), 1);
        read_to_the_end(&mut player);
        assert_eq!(player.list.len(), 5);
        // A playlist alone says that it is one, and two say how many.
        assert_eq!(player.address_hint(CHILL), "a playlist of YouTube");
        player.ask_for_address();
        type_address(&mut player, &format!("{CHILL} {CHILL}"));
        assert!(player.address_key(Key::Enter));
        assert_eq!(news(&player), Some("reading 2 playlists of YouTube"));
        read_to_the_end(&mut player);
        assert_eq!(player.list.len(), 11);
    }

    #[test]
    fn a_playlist_of_the_net_comes_in_at_the_end_and_starts_if_nothing_plays() {
        let mut player = player_of(&[], net_with_a_playlist());
        let chill = net::address(CHILL).unwrap().unwrap();
        player.read_list(chill.clone());
        read_to_the_end(&mut player);
        let tracks: Vec<_> = player.list.tracks().to_vec();
        assert_eq!(
            tracks,
            [
                PathBuf::from("https://www.youtube.com/watch?v=wOMwO5T3yT4"),
                PathBuf::from("https://www.youtube.com/watch?v=GBUCmMxmup0"),
                PathBuf::from("https://www.youtube.com/watch?v=WI4-HUn8dFc"),
            ]
        );
        // They go by what the playlist called them, with nobody asked about any of them.
        assert_eq!(player.tags.title(&tracks[1]), "LONG NIGHTS");
        assert_eq!(player.tags.duration(&tracks[1]), Some(2625.0));
        assert_eq!(player.summary(), "3 files   2:07:08");
        // The first of them plays, and the one that is private is said to be left out.
        assert_eq!(player.list.playing(), Some(0));
        assert_eq!(loaded(&player), Some("SPACE TRIP"));
        assert_eq!(
            news(&player),
            Some("added 3 files from A list of the test; 1 that cannot be had left out")
        );
        assert!(player.notes.is_empty());

        // Read again while something plays: nothing moves but the end of the playlist.
        player.scroll.cursor = 1;
        player.read_list(chill);
        read_to_the_end(&mut player);
        assert_eq!(player.list.len(), 6);
        assert_eq!(player.list.playing(), Some(0));
        assert_eq!(player.scroll.cursor, 1);
        assert_eq!(loaded(&player), Some("SPACE TRIP"));
    }

    #[test]
    fn a_playlist_that_comes_in_while_a_filter_is_on_shows_what_passes() {
        let mut player = player_of(&["/m/space.mp3", "/m/other.mp3"], net_with_a_playlist());
        type_filter(&mut player, "space");
        player.filter_key(Key::Enter);
        assert_eq!(player.rows(), 1);
        player.read_list(net::address(CHILL).unwrap().unwrap());
        read_to_the_end(&mut player);
        assert_eq!(player.list.len(), 5);
        // The two that are called SPACE TRIP, and the file there was. The filter stays.
        assert_eq!(player.rows(), 3);
        assert_eq!(player.filter, "space");
        // Nothing was playing, so the first of what came in plays: the first that shows.
        assert_eq!(player.list.playing(), Some(2));
        assert_eq!(loaded(&player), Some("SPACE TRIP"));
    }

    #[test]
    fn a_playlist_that_is_empty_or_cannot_be_read_says_so_and_adds_nothing() {
        let mut player = player_of(&["/m/a.mp3"], net_with_a_playlist());
        let gone = "https://www.youtube.com/playlist?list=PLgone";
        player.read_list(net::address(gone).unwrap().unwrap());
        read_to_the_end(&mut player);
        assert_eq!(player.list.len(), 1);
        let said = "a playlist of YouTube could not be read: the playlist does not exist";
        assert_eq!(news(&player), Some(said));
        assert_eq!(player.notes, [said], "it is in the report too");

        let empty = "https://www.youtube.com/playlist?list=PLempty";
        player.read_list(net::address(empty).unwrap().unwrap());
        read_to_the_end(&mut player);
        assert_eq!(player.list.len(), 1);
        assert_eq!(
            news(&player),
            Some("there is nothing to play in that playlist")
        );
        assert_eq!(player.list.playing(), None);
    }

    #[test]
    fn with_nothing_being_read_there_is_nothing_to_take_in() {
        let mut player = player(&["a"]);
        player.take_in();
        assert!(player.reading.is_empty());
        assert_eq!(player.list.len(), 1);
        assert_eq!(news(&player), None);
    }

    #[test]
    fn what_was_typed_is_taken_back_whole_with_all_that_came_in_for_it() {
        let mut player = player_of(&["/m/a.mp3"], net_with_a_playlist());
        player.play(0);
        player.ask_for_address();
        type_address(&mut player, &format!("{ZOO} {CHILL}"));
        player.address_key(Key::Enter);
        read_to_the_end(&mut player);
        assert_eq!(player.list.len(), 5);
        player.step(true);
        assert_eq!(player.list.tracks(), [PathBuf::from("/m/a.mp3")]);
        assert_eq!(news(&player), Some("took out the 4 files added"));
        assert_eq!(loaded(&player), Some("A"));
        player.step(false);
        assert_eq!(player.list.len(), 5);
        assert_eq!(news(&player), Some("added 4 files again"));
        assert!(player.reading.is_empty(), "all of it had come in");
    }

    /// The address of the first video in the playlist that `net_with_a_playlist` knows, as
    /// it comes in from there.
    fn space_trip() -> Listed {
        let address = "https://www.youtube.com/watch?v=wOMwO5T3yT4";
        Listed {
            address: net::address(address).unwrap().unwrap(),
            title: Some("SPACE TRIP".into()),
            duration: Some(2247.0),
        }
    }

    #[test]
    fn a_playlist_still_coming_in_when_taken_back_stops_and_made_again_is_read_on() {
        let mut player = player_of(&["/m/a.mp3"], net_with_a_playlist());
        player.play(0);
        // The first of it has come in, and the rest is on its way.
        let address = net::address(CHILL).unwrap().unwrap();
        let addition = player.list.addition();
        let (send, came) = mpsc::channel();
        let had = 0;
        let asked = Asked {
            address,
            addition,
            had,
        };
        player.reading.push(Reading { came, asked });
        send.send(Came::Track(space_trip())).unwrap();
        player.take_in();
        assert_eq!(player.list.len(), 2);
        player.step(true);
        assert_eq!(player.list.len(), 1);
        assert_eq!(
            news(&player),
            Some("took out the 1 file added; stopped reading the playlist of YouTube")
        );
        assert!(player.reading.is_empty());
        assert!(
            send.send(Came::Track(space_trip())).is_err(),
            "it is still listened to"
        );
        player.stop();
        player.step(false);
        assert_eq!(
            news(&player),
            Some("added 1 file again; reading the playlist of YouTube again")
        );
        read_to_the_end(&mut player);
        // The rest of it, and not the first a second time.
        let ids: Vec<String> = player.list.tracks()[1..]
            .iter()
            .map(|path| {
                path.to_string_lossy()
                    .replace("https://www.youtube.com/watch?v=", "")
            })
            .collect();
        assert_eq!(ids, ["wOMwO5T3yT4", "GBUCmMxmup0", "WI4-HUn8dFc"]);
        assert_eq!(
            loaded(&player),
            None,
            "the rest of a playlist starts nothing"
        );
        // Taken back now, all of it goes, and there is nothing to stop.
        player.step(true);
        assert_eq!(player.list.len(), 1);
        assert_eq!(news(&player), Some("took out the 3 files added"));

        // Taken back before any of it came in, it is only stopped, and made again it is
        // read from its start.
        let mut player = player_of(&["/m/a.mp3"], net_with_a_playlist());
        player.ask_for_address();
        type_address(&mut player, CHILL);
        player.address_key(Key::Enter);
        player.step(true);
        assert_eq!(
            news(&player),
            Some("stopped reading the playlist of YouTube")
        );
        assert!(player.reading.is_empty());
        assert_eq!(player.list.len(), 1);
        player.step(false);
        assert_eq!(news(&player), Some("reading the playlist of YouTube again"));
        read_to_the_end(&mut player);
        assert_eq!(player.list.len(), 4);
        // Nothing was playing, and the first of it plays as it comes in.
        assert_eq!(loaded(&player), Some("SPACE TRIP"));
    }

    #[test]
    fn a_playlist_of_youtube_that_came_to_nothing_leaves_nothing_to_take_back() {
        let mut player = player_of(&["/m/a.mp3", "/m/b.mp3"], net_with_a_playlist());
        let gone = "https://www.youtube.com/playlist?list=PLgone";
        // A file is removed while it is being read, and put back once it has been: the
        // removal before it is next to be put back.
        player.remove_under_cursor();
        player.ask_for_address();
        type_address(&mut player, gone);
        player.address_key(Key::Enter);
        player.remove_under_cursor();
        read_to_the_end(&mut player);
        player.step(true);
        assert_eq!(news(&player), Some("put back b"));
        player.step(true);
        assert_eq!(news(&player), Some("put back a"));
        assert_eq!(player.list.len(), 2);

        // Read to its end while nothing came after it, it is gone at once.
        let mut player = player_of(&["/m/a.mp3", "/m/b.mp3"], net_with_a_playlist());
        player.remove_under_cursor();
        let saved = Saved {
            name: "mine".into(),
            path: "/lists/mine.m3u8".into(),
        };
        player.list.set_saved(saved);
        player.ask_for_address();
        type_address(&mut player, gone);
        player.address_key(Key::Enter);
        read_to_the_end(&mut player);
        assert!(!player.list.changed(), "nothing came of it");
        player.step(true);
        assert_eq!(news(&player), Some("put back a"));
        assert_eq!(player.list.len(), 2);
    }

    #[test]
    fn an_empty_playlist_says_what_is_to_be_done_or_what_is_on_its_way() {
        let mut player = player_of(&[], net_with_a_playlist());
        assert_eq!(player.says_when_empty(), EMPTY_LIST);
        player.read_list(net::address(CHILL).unwrap().unwrap());
        assert_eq!(player.says_when_empty(), LIST_COMING);
        read_to_the_end(&mut player);
        // With a filter that nothing passes, it is the filter that is spoken of.
        type_filter(&mut player, "nothing is called this");
        assert_eq!(player.says_when_empty(), NOTHING_PASSES);
        player.end_filter();
        while player.list.len() > 0 {
            player.remove_under_cursor();
        }
        assert_eq!(player.says_when_empty(), EMPTY_LIST);
    }

    #[test]
    fn a_saved_playlist_says_what_its_tracks_on_the_net_are_called() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a"]);
        player.net = Arc::new(net::testing::answering(site));
        player.add(vec![PathBuf::from(ZOO), PathBuf::from(RICK)]);
        player.play(1);
        ask_the_site(&player);
        player.settle();
        player.ask_for_name();
        type_name(&mut player, "from the net");
        assert!(player.save_key(Key::Enter));
        assert_eq!(news(&player), Some("saved from the net: 3 files"));
        let file = scratch.path().join("data/playlists/from the net.m3u8");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!("#EXTM3U\n/m/a.mp3\n#EXTINF:19,Me at the zoo\n{ZOO}\n{RICK}\n")
        );

        // Opened in another player, the track goes by that name with nobody asked.
        let mut other = player_at_home(&scratch, &[]);
        other.net = Arc::new(net::testing::unasked());
        other.open_picker();
        assert!(other.picker_key(Key::Enter));
        assert_eq!(other.list.len(), 3);
        assert_eq!(other.tags.title(Path::new(ZOO)), "Me at the zoo");
        assert_eq!(other.tags.duration(Path::new(ZOO)), Some(19.0));
        assert_eq!(
            other.tags.title(Path::new(RICK)),
            "youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }

    #[test]
    fn near_its_end_a_file_has_the_next_lined_up_and_the_player_goes_over_with_the_sound() {
        let mut player = player(&["a", "b", "c"]);
        read_tags(&mut player);
        player.play(0);
        player.follow();
        assert_eq!(lined_up(&player), None, "the end is a long way off");

        player.deck.clock.seek(96.0);
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));
        assert_eq!(loaded(&player), Some("A"));
        player.take_changed();

        // The sound device is handed the first of the next file while the last of this one
        // is still to be heard.
        player.deck.audio.hand_over(100.0);
        player.deck.clock.seek(99.98);
        player.follow();
        assert_eq!(loaded(&player), Some("A"));
        assert_eq!(player.list.playing(), Some(0));
        assert!(!player.take_changed());

        player.deck.clock.seek(100.01);
        player.follow();
        assert_eq!(loaded(&player), Some("B"));
        assert_eq!(player.list.playing(), Some(1));
        assert_eq!(
            player.scroll.cursor, 1,
            "the cursor was on the file that played"
        );
        let position = player.deck.position();
        assert!((0.01..1.0).contains(&position), "at {position}");
        assert_eq!(player.heard.len(), 2);
        assert_eq!(lined_up(&player), None);
        assert!(player.take_changed(), "the screen has to show it");

        // And so on down the list, to the last file, which has nothing after it.
        player.move_cursor(-1);
        player.deck.clock.seek(97.0);
        player.follow();
        assert_eq!(lined_up(&player), Some("C"));
        player.deck.audio.hand_over(100.0);
        player.deck.clock.seek(100.0);
        player.follow();
        assert_eq!(loaded(&player), Some("C"));
        assert_eq!(player.list.playing(), Some(2));
        assert_eq!(player.scroll.cursor, 0, "the cursor had been moved off it");
        player.deck.clock.seek(97.0);
        player.follow();
        assert_eq!(lined_up(&player), None);
        assert_eq!(player.heard.len(), 3);
    }

    /// The title of the file at `place`, as the made-up tags have it.
    fn title_of(player: &Player, place: usize) -> String {
        tags::stem(player.list.get(place).unwrap()).to_uppercase()
    }

    /// The places of the files in the turns of the shuffle.
    fn turns(player: &Player) -> Vec<usize> {
        let order = (0..player.list.len()).map(|turn| player.list.at_turn(turn, true));
        order.collect()
    }

    /// Play on with `n` from the file playing until there is no next, and return the
    /// places that played, the first one with them.
    fn played_through(player: &mut Player) -> Vec<usize> {
        let mut played = Vec::from_iter(player.list.playing());
        while player.next() {
            played.push(player.list.playing().unwrap());
        }
        played
    }

    #[test]
    fn turning_the_shuffle_on_and_off_lines_up_what_follows_now() {
        let mut player = near_the_end(&["a", "b", "c", "d", "e", "f", "g", "h"]);
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));
        player.toggle_shuffle();
        assert_eq!(news(&player), Some("shuffle on"));
        // The shuffle begins from the file playing.
        assert_eq!(player.list.at_turn(0, true), 0);
        let next = title_of(&player, player.list.at_turn(1, true));
        assert_ne!(next, "B", "the shuffle would have changed nothing here");
        // What was lined up is let go of, and what follows now is lined up in its place.
        player.follow();
        assert_eq!(lined_up(&player), None);
        player.follow();
        assert_eq!(lined_up(&player), Some(next.as_str()));
        // Off again, and it is the next in the playlist once more.
        player.toggle_shuffle();
        assert_eq!(news(&player), Some("shuffle off"));
        player.follow();
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));
        // On again: the same shuffle, from the same file.
        player.toggle_shuffle();
        player.follow();
        player.follow();
        assert_eq!(lined_up(&player), Some(next.as_str()));
        // And the sound goes over to it with nothing between.
        player.deck.audio.hand_over(100.0);
        player.deck.clock.seek(100.0);
        player.follow();
        assert_eq!(loaded(&player), Some(next.as_str()));
        assert_eq!(player.list.playing(), Some(player.list.at_turn(1, true)));
    }

    #[test]
    fn a_shuffle_plays_every_file_once_from_the_one_picked_and_back() {
        let mut player = player(&["a", "b", "c", "d", "e", "f"]);
        read_tags(&mut player);
        player.toggle_shuffle();
        player.play(3);
        let played = played_through(&mut player);
        assert_eq!(played, turns(&player));
        assert_eq!(played[0], 3);
        assert_ne!(played, [3, 4, 5, 0, 1, 2], "not shuffled");
        // Back from near the start of each, the same way back.
        for &place in played.iter().rev().skip(1) {
            player.previous();
            assert_eq!(player.list.playing(), Some(place));
        }
        // The first of the shuffle has none before it: it starts again.
        player.previous();
        assert_eq!(player.list.playing(), Some(3));
        // Picked by hand, another file begins the shuffle in its turn.
        player.play(0);
        assert_eq!(played_through(&mut player).len(), 6);
    }

    #[test]
    fn a_looped_playlist_goes_round_and_back_round() {
        let mut player = player(&["a", "b", "bad", "c"]);
        read_tags(&mut player);
        player.change_looping();
        assert_eq!(player.looping, Looping::All);
        assert_eq!(news(&player), Some("loop all"));
        player.play(3);
        assert!(player.next(), "on round to the first");
        assert_eq!(player.list.playing(), Some(0));
        player.previous();
        assert_eq!(player.list.playing(), Some(3), "back round to the last");
        player.previous();
        assert_eq!(player.list.playing(), Some(1), "past what will not play");
        // The end of the last file goes on to the first as well.
        player.play(3);
        player.go_on();
        assert_eq!(player.list.playing(), Some(0));
        // Shuffled, it goes round the shuffle.
        player.toggle_shuffle();
        let order = turns(&player);
        for &place in order.iter().skip(1).chain(&order[..1]) {
            if place == 2 {
                continue;
            }
            assert!(player.next());
            assert_eq!(player.list.playing(), Some(place));
        }
        // With nothing that will play, round once and no more.
        let mut bad = self::player(&["bad1", "bad2"]);
        bad.change_looping();
        assert!(!bad.start_at(0, 0.0));
        assert_eq!(bad.skipped, 2);
    }

    #[test]
    fn a_looped_file_plays_again_and_n_still_goes_on() {
        let mut player = near_the_end(&["a", "b", "c"]);
        player.change_looping();
        player.change_looping();
        assert_eq!(player.looping, Looping::One);
        assert_eq!(news(&player), Some("loop one"));
        // It follows itself with no gap.
        player.follow();
        assert_eq!(lined_up(&player), Some("A"));
        player.deck.audio.hand_over(100.0);
        player.deck.clock.seek(100.0);
        player.follow();
        assert_eq!(loaded(&player), Some("A"));
        assert_eq!(player.list.playing(), Some(0));
        // Over without a join, it starts again as well.
        player.go_on();
        assert_eq!(player.list.playing(), Some(0));
        // n and p go on to others all the same.
        assert!(player.next());
        assert_eq!(player.list.playing(), Some(1));
        player.previous();
        assert_eq!(player.list.playing(), Some(0));
        // The key goes round to nothing again.
        player.change_looping();
        assert_eq!(player.looping, Looping::Off);
        assert_eq!(news(&player), Some("loop off"));
    }

    #[test]
    fn the_file_playing_removed_in_a_shuffle_gives_way_to_the_next_in_it() {
        let mut player = player(&["a", "b", "c", "d", "e"]);
        read_tags(&mut player);
        player.toggle_shuffle();
        player.play(2);
        let next = title_of(&player, player.list.at_turn(1, true));
        assert_eq!(player.scroll.cursor, 2);
        player.remove_under_cursor();
        assert_eq!(loaded(&player), Some(next.as_str()));
        // A file looped gives way the same.
        player.looping = Looping::One;
        let playing = player.list.playing().unwrap();
        let next = title_of(&player, player.list.at_turn(1, true));
        player.scroll.cursor = playing;
        player.remove_under_cursor();
        assert_eq!(loaded(&player), Some(next.as_str()));
        // The last one gone, nothing plays.
        let mut alone = self::player(&["a"]);
        read_tags(&mut alone);
        alone.toggle_shuffle();
        alone.play(0);
        alone.remove_under_cursor();
        assert_eq!(loaded(&alone), None);
    }

    #[test]
    fn a_shuffle_plays_only_the_files_that_pass_the_filter() {
        let mut player = player(&["a1", "b", "a2", "c", "a3"]);
        read_tags(&mut player);
        type_filter(&mut player, "a");
        player.toggle_shuffle();
        player.play(0);
        let mut played = played_through(&mut player);
        played.sort_unstable();
        assert_eq!(played, [0, 2, 4]);
    }

    #[test]
    fn the_bar_says_what_is_shuffled_and_looped() {
        let mut player = player(&["a"]);
        assert_eq!(player.details(), "vol 100");
        player.toggle_shuffle();
        assert_eq!(player.details(), "shuffle   vol 100");
        player.change_looping();
        assert_eq!(player.details(), "shuffle   loop all   vol 100");
        player.change_looping();
        player.toggle_shuffle();
        assert_eq!(player.details(), "loop one   vol 100");
    }

    #[test]
    fn s_and_l_typed_into_the_filter_are_letters_of_it() {
        let mut player = player(&["a"]);
        type_filter(&mut player, "sl");
        assert_eq!(player.filter, "sl");
        assert!(!player.shuffle);
        assert_eq!(player.looping, Looping::Off);
    }

    #[test]
    fn a_file_the_filter_hides_is_passed_over_for_the_next_that_shows() {
        let mut player = player(&["a1", "b", "a2", "c"]);
        read_tags(&mut player);
        type_filter(&mut player, "a");
        assert!(player.start_at(1, 0.0));
        assert_eq!(player.list.playing(), Some(2));
        // Shuffled, the next that shows in the shuffle.
        player.shuffle = true;
        player.list.shuffle_from(3);
        let next = turns(&player).into_iter().find(|&place| place % 2 == 0);
        assert!(player.start_at(3, 0.0));
        assert_eq!(player.list.playing(), next);
    }

    #[test]
    fn a_looped_file_the_filter_hides_plays_again_all_the_same() {
        let mut player = near_the_end(&["a", "b", "c"]);
        player.looping = Looping::One;
        type_filter(&mut player, "b");
        // With no gap, it follows itself.
        player.follow();
        assert_eq!(lined_up(&player), Some("A"));
        // Over without a join, it starts again.
        player.go_on();
        assert_eq!(player.list.playing(), Some(0));
        assert_eq!(loaded(&player), Some("A"));
    }

    #[test]
    fn the_space_bar_begins_a_shuffle_from_the_file_under_the_cursor() {
        let mut player = player(&["a", "b", "c", "d", "e", "f"]);
        read_tags(&mut player);
        player.toggle_shuffle();
        player.scroll.cursor = 4;
        player.toggle();
        assert_eq!(player.list.playing(), Some(4));
        assert_eq!(player.list.at_turn(0, true), 4);
        assert_eq!(played_through(&mut player).len(), 6);
        // From a place there is no file at, nothing starts, shuffled or not.
        assert!(!player.start_at(6, 0.0));
        player.shuffle = false;
        assert!(!player.start_at(6, 0.0));
    }

    #[test]
    fn the_first_file_is_the_first_of_the_shuffle_where_there_is_one() {
        let mut player = player(&["a", "b", "c", "d"]);
        assert_eq!(player.first(), Some(0));
        player.shuffle = true;
        assert_eq!(player.first(), Some(player.list.at_turn(0, true)));
        assert_eq!(player.first(), Some(turns(&player)[0]));
        assert_eq!(self::player(&[]).first(), None);
    }

    #[test]
    fn a_pause_holds_through_the_change_of_file() {
        let mut player = near_the_end(&["a", "b"]);
        player.follow();
        player.deck.audio.hand_over(100.0);
        // Paused in the moment between the last of one file and the first of the next.
        player.deck.clock.seek(100.0);
        player.toggle();
        player.follow();
        assert_eq!(loaded(&player), Some("B"));
        assert!(player.deck.paused);
        let position = player.deck.position();
        assert!(position < 0.01, "at {position}");
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(player.deck.position(), position, "the clock ran on");
    }

    #[test]
    fn what_is_lined_up_is_let_go_of_when_something_else_comes_next() {
        let mut player = near_the_end(&["a", "b", "c", "d"]);
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));

        // It is removed, and the file after it comes next now.
        player.move_cursor(1);
        player.remove_under_cursor();
        player.follow();
        assert_eq!(lined_up(&player), None);
        player.follow();
        assert_eq!(lined_up(&player), Some("C"));

        // That one is moved down a place, past the last.
        player.shift_under_cursor(true);
        assert_eq!(names(&player), ["a", "d", "c"]);
        player.follow();
        player.follow();
        assert_eq!(lined_up(&player), Some("D"));

        // A filter leaves it out, and the file that plays as well.
        type_filter(&mut player, "c");
        player.follow();
        player.follow();
        assert_eq!(lined_up(&player), Some("C"));
        player.end_filter();
        player.follow();
        player.follow();
        assert_eq!(lined_up(&player), Some("D"));

        // A seek starts the sound afresh, and here it goes too far back for the end to
        // be near.
        player.deck.seek_by(-50.0);
        assert_eq!(lined_up(&player), None);
        player.follow();
        assert_eq!(lined_up(&player), None);

        // So does going on to another file by hand.
        player.deck.clock.seek(96.0);
        player.follow();
        assert_eq!(lined_up(&player), Some("D"));
        assert!(player.next());
        assert_eq!(loaded(&player), Some("D"));
        assert_eq!(lined_up(&player), None);
        player.follow();
        assert_eq!(lined_up(&player), None);

        // And stopping.
        player.deck.clock.seek(96.0);
        player.follow();
        assert_eq!(lined_up(&player), Some("C"));
        player.stop();
        assert_eq!(lined_up(&player), None);
        player.follow();
        assert_eq!(lined_up(&player), None);
    }

    #[test]
    fn a_file_is_lined_up_only_if_its_tags_are_in_and_say_it_will_play() {
        let mut player = player(&["a", "b", "bad", "d"]);
        // Playing a file reads its tags, and those of no other.
        player.play(0);
        player.deck.clock.seek(96.0);
        player.follow();
        assert_eq!(lined_up(&player), None, "nobody has read the tags of b");
        assert_eq!(
            player.tags.asked_next(),
            Some(Path::new("/m/b.mp3")),
            "they are asked for ahead of all others"
        );
        // It starts when the file before it has ended, as it always did.
        player.go_on();
        assert_eq!(loaded(&player), Some("B"));

        read_tags(&mut player);
        player.deck.clock.seek(96.0);
        player.follow();
        assert_eq!(lined_up(&player), None, "the file after b will not play");
        player.go_on();
        assert_eq!(loaded(&player), Some("D"));
        assert_eq!(player.skipped, 1);
    }

    #[test]
    fn nothing_is_lined_up_behind_a_file_that_has_not_begun_to_sound() {
        let mut player = near_the_end(&["a", "b"]);
        // As after a seek: the sound was started afresh, and none of it has reached the
        // device. A seek that is held down would start a second decoder with every repeat.
        player.deck.audio.pretend_begun(false);
        player.follow();
        assert_eq!(lined_up(&player), None);
        player.deck.audio.pretend_begun(true);
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));
    }

    #[test]
    fn a_file_that_does_not_say_how_long_it_is_has_the_next_lined_up_once_it_is_decoded() {
        let mut player = player(&["endless", "b"]);
        read_tags(&mut player);
        player.play(0);
        player.deck.clock.seek(500.0);
        player.follow();
        assert_eq!(lined_up(&player), None);
        player.deck.audio.pretend_decoded();
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));
    }

    #[test]
    fn with_a_filter_on_the_next_file_that_shows_is_the_one_lined_up() {
        let mut player = player(&["apple", "berry", "apricot"]);
        read_tags(&mut player);
        type_filter(&mut player, "ap");
        assert_eq!(showing(&player), ["apple", "apricot"]);
        player.play(0);
        player.deck.clock.seek(96.0);
        player.follow();
        assert_eq!(lined_up(&player), Some("APRICOT"));

        player.deck.audio.hand_over(100.0);
        player.deck.clock.seek(100.5);
        player.follow();
        assert_eq!(loaded(&player), Some("APRICOT"));
        assert_eq!(player.list.playing(), Some(2));
        assert_eq!(player.scroll.cursor, 1, "its line in what shows");
    }

    #[test]
    fn a_file_whose_sound_has_begun_cannot_be_let_go_of_and_gives_way_to_what_comes_next() {
        let mut player = near_the_end(&["a", "b", "c"]);
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));
        // The sound device has the first of b, and b is removed before that is heard.
        player.deck.audio.hand_over(100.0);
        player.move_cursor(1);
        player.remove_under_cursor();
        player.follow();
        assert_eq!(loaded(&player), Some("C"));
        assert_eq!(player.list.playing(), Some(1));
        assert_eq!(lined_up(&player), None);
        let position = player.deck.position();
        assert!(position < 1.0, "at {position}");

        // With nothing after it, the playing stops there.
        let mut player = near_the_end(&["a", "b"]);
        player.follow();
        player.deck.audio.hand_over(100.0);
        player.move_cursor(1);
        player.remove_under_cursor();
        player.follow();
        assert_eq!(loaded(&player), None);
        assert_eq!(player.list.playing(), None);
        assert_eq!(lined_up(&player), None);
    }

    #[test]
    fn lining_up_that_fails_is_not_tried_again_for_the_same_file() {
        let mut player = near_the_end(&["a", "b"]);
        player.follow();
        // The sound has gone over and the clock has not: the output takes no other file
        // then, as it would not if ffmpeg could not be started.
        player.deck.audio.hand_over(100.0);
        player.deck.lined_up = LinedUp::Nothing;
        assert!(player.deck.wants_next());
        player.follow();
        assert!(matches!(player.deck.lined_up, LinedUp::GivenUp));
        assert!(!player.deck.wants_next());
        player.follow();
        assert!(matches!(player.deck.lined_up, LinedUp::GivenUp));

        // Another file starts with a clean sheet.
        player.play(1);
        assert!(matches!(player.deck.lined_up, LinedUp::Nothing));
    }

    #[test]
    fn a_seek_past_the_end_of_a_file_ends_it_and_is_not_held_against_it() {
        let mut player = player(&["endless", "b"]);
        player.play(0);
        // The file does not say how long it is, so nothing keeps a seek from landing past
        // its end, where the decoder has nothing to give.
        player.deck.seek_by(500.0);
        player.give_up_on_playing();
        assert_eq!(loaded(&player), Some("B"));
        assert_eq!(player.tags.bad(Path::new("/m/endless.mp3")), None);
        assert_eq!(player.skipped, 0);
        assert!(player.notes.is_empty());

        // It plays again. And a file that gives nothing from its very start is still
        // found out.
        player.previous();
        assert_eq!(loaded(&player), Some("ENDLESS"));
        player.give_up_on_playing();
        let reason = "ffmpeg found no sound to decode";
        assert_eq!(player.tags.bad(Path::new("/m/endless.mp3")), Some(reason));
        assert_eq!(player.skipped, 1);
    }

    #[test]
    fn a_file_that_followed_another_with_no_gap_began_at_its_start() {
        let mut player = near_the_end(&["a", "b", "c"]);
        // The first file was sought in. The one that follows it was not.
        player.deck.seek_by(1.0);
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));
        player.deck.audio.hand_over(100.0);
        player.deck.clock.seek(100.5);
        player.follow();
        assert_eq!(loaded(&player), Some("B"));
        assert_eq!(player.deck.began_at, 0.0);
    }

    /// The size of the terminal in the tests of the mouse: a heading on lines 0 and 1, the
    /// list on the ten lines from 2, the note on line 12 and the bar on lines 13 and 14.
    const SIZE: (u32, u32) = (80, 15);

    /// What the player makes of the mouse doing `did` over column `x` of line `y`.
    fn mouse(player: &mut Player, did: MouseDid, x: u32, y: u32) -> Option<Key> {
        player.mouse(Mouse { did, x, y }, SIZE, true)
    }

    /// Click the left button on line `y` of the terminal.
    fn click(player: &mut Player, y: u32) {
        assert_eq!(mouse(player, MouseDid::Down(Button::Left), 10, y), None);
        assert_eq!(mouse(player, MouseDid::Up(Button::Left), 10, y), None);
    }

    #[test]
    fn one_click_on_a_file_plays_it() {
        let mut player = player(&["a", "b", "c", "bad", "e"]);
        player.page = 10;
        player.play(0);
        // The third file is on the third line of the list.
        click(&mut player, 4);
        assert_eq!(loaded(&player), Some("C"));
        assert_eq!(player.list.playing(), Some(2));
        assert_eq!(player.scroll.cursor, 2);

        // The cursor goes to the line as soon as the button is down, and nothing plays
        // until it comes up there.
        mouse(&mut player, MouseDid::Down(Button::Left), 3, 2);
        assert_eq!(player.scroll.cursor, 0);
        assert_eq!(loaded(&player), Some("C"));
        mouse(&mut player, MouseDid::Up(Button::Left), 70, 2);
        assert_eq!(loaded(&player), Some("A"));

        // Moved to another line and let go there, it was no click.
        mouse(&mut player, MouseDid::Down(Button::Left), 3, 3);
        mouse(&mut player, MouseDid::Dragged(Button::Left), 3, 4);
        mouse(&mut player, MouseDid::Up(Button::Left), 3, 4);
        assert_eq!(loaded(&player), Some("A"));
        // Nor is it one when the mouse came back to the line it left.
        mouse(&mut player, MouseDid::Down(Button::Left), 3, 3);
        mouse(&mut player, MouseDid::Dragged(Button::Left), 3, 4);
        mouse(&mut player, MouseDid::Dragged(Button::Left), 3, 3);
        mouse(&mut player, MouseDid::Up(Button::Left), 3, 3);
        assert_eq!(loaded(&player), Some("A"));

        // A click under the last file or on the heading plays nothing.
        for y in [7, 11, 0, 1] {
            click(&mut player, y);
            assert_eq!(loaded(&player), Some("A"), "after a click on line {y}");
        }
        // A file that will not play says so, and what was playing goes on.
        click(&mut player, 5);
        assert_eq!(loaded(&player), Some("A"));
        assert_eq!(news(&player), Some("cannot play bad.mp3: it is bad"));
        // A click ends a pause, as Enter does.
        player.toggle();
        click(&mut player, 6);
        assert_eq!(loaded(&player), Some("E"));
        assert!(!player.deck.paused);
    }

    #[test]
    fn a_click_is_aimed_at_what_is_on_screen() {
        let names: Vec<String> = (0..40).map(|n| format!("file{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut player = player(&names);
        player.page = 10;
        // The list has been moved on by six lines.
        mouse(&mut player, MouseDid::WheelDown, 5, 5);
        mouse(&mut player, MouseDid::WheelDown, 5, 5);
        click(&mut player, 2);
        assert_eq!(loaded(&player), Some("FILE6"));
        click(&mut player, 11);
        assert_eq!(loaded(&player), Some("FILE15"));

        // With a filter on, a line is a file that shows.
        type_filter(&mut player, "file3");
        assert_eq!(showing(&player).len(), 11);
        // The filter is still being typed. A click plays, and keeps it.
        click(&mut player, 4);
        assert_eq!(loaded(&player), Some("FILE31"));
        assert_eq!(player.at(), At::List);
        assert_eq!(player.filter, "file3");

        // In a terminal with no room for a heading the list begins on the first line.
        let small = (80, 6);
        player.end_filter();
        player.scroll = Scroll::default();
        for did in [MouseDid::Down(Button::Left), MouseDid::Up(Button::Left)] {
            player.mouse(Mouse { did, x: 0, y: 1 }, small, true);
        }
        assert_eq!(loaded(&player), Some("FILE1"));
    }

    #[test]
    fn the_mouse_leaves_a_name_that_is_being_typed_alone() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a", "b"]);
        player.page = 10;
        player.play(0);
        player.ask_for_name();
        assert_eq!(player.at(), At::Save);
        click(&mut player, 3);
        mouse(&mut player, MouseDid::Down(Button::Right), 3, 3);
        assert_eq!(player.at(), At::Save);
        assert_eq!(loaded(&player), Some("A"));
        assert_eq!(player.scroll.cursor, 0);
    }

    #[test]
    fn a_click_on_an_empty_playlist_brings_up_the_folders() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &[]);
        player.page = 10;
        // Not on the heading, which says nothing of the kind.
        click(&mut player, 0);
        click(&mut player, 1);
        assert_eq!(player.at(), At::List);
        click(&mut player, 6);
        assert_eq!(player.at(), At::Browser);
    }

    #[test]
    fn in_the_folders_a_click_goes_in_or_marks_and_the_right_button_goes_back() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &[]);
        player.page = 10;
        player.open_browser();
        let browser = |player: &Player| -> (String, usize, usize) {
            let Over::Browser(browser) = &player.over else {
                panic!("the browser is not up");
            };
            let folder = browser.folder().file_name().expect("a name");
            (
                folder.to_string_lossy().into_owned(),
                browser.scroll.cursor,
                browser.marked().len(),
            )
        };
        // In Music: the folders album and empty, then the file loose.ogg.
        assert_eq!(browser(&player), ("Music".into(), 0, 0));
        click(&mut player, 4);
        assert_eq!(browser(&player), ("Music".into(), 2, 1), "a file is marked");
        click(&mut player, 4);
        assert_eq!(
            browser(&player),
            ("Music".into(), 2, 0),
            "and its mark taken off"
        );
        click(&mut player, 2);
        assert_eq!(
            browser(&player),
            ("album".into(), 0, 0),
            "a folder is gone into"
        );
        // Two files in there are marked, and the cursor stays on the one clicked last.
        click(&mut player, 2);
        click(&mut player, 3);
        assert_eq!(browser(&player), ("album".into(), 1, 2));
        // A click under the last line does nothing.
        click(&mut player, 9);
        assert_eq!(browser(&player), ("album".into(), 1, 2));

        // The right button goes back out, onto the folder that was left.
        mouse(&mut player, MouseDid::Down(Button::Right), 40, 8);
        assert_eq!(browser(&player), ("Music".into(), 0, 2));
        // What is marked is added with Enter, as ever.
        assert!(player.browser_key(Key::Enter));
        assert_eq!(names(&player), ["1 one", "2 two"]);
    }

    #[test]
    fn a_click_opens_a_saved_playlist_and_the_right_button_leaves_the_list_of_them() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a"]);
        player.page = 10;
        for (name, files) in [
            ("evening", "/m/x.mp3\n/m/y.mp3\n"),
            ("morning", "/m/z.mp3\n"),
        ] {
            let path = scratch.path().join(format!("data/playlists/{name}.m3u8"));
            fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
            fs::write(path, files).expect("a file");
        }
        player.open_picker();
        assert_eq!(player.at(), At::Picker);
        mouse(&mut player, MouseDid::Down(Button::Right), 5, 5);
        assert_eq!(player.at(), At::List, "the right button left the list");
        assert_eq!(names(&player), ["a"]);

        player.open_picker();
        click(&mut player, 3);
        assert_eq!(player.at(), At::List);
        assert_eq!(names(&player), ["z"]);
        assert_eq!(
            player.list.saved().map(|saved| saved.name.as_str()),
            Some("morning")
        );
    }

    /// Whether the sound is `seconds` into the file, to a millionth of a second.
    fn is_at(player: &Player, seconds: f64) -> bool {
        (player.deck.position() - seconds).abs() < 1e-6
    }

    /// Where in the file the sound is.
    fn position(player: &Player) -> f64 {
        player.deck.position()
    }

    #[test]
    fn a_click_on_the_line_of_the_bar_goes_to_that_place_in_the_file() {
        let mut player = player(&["a", "b"]);
        player.play(0);
        // The file is a hundred seconds long and the line eighty columns wide. Column 39
        // is just short of the middle.
        mouse(&mut player, MouseDid::Down(Button::Left), 39, 13);
        let at = position(&player);
        assert!((49.3..49.5).contains(&at), "at {at}");
        mouse(&mut player, MouseDid::Up(Button::Left), 39, 13);
        let at = position(&player);
        assert!((49.3..49.5).contains(&at), "at {at}");
        assert_eq!(player.scrub, None);
        assert_eq!(loaded(&player), Some("A"));

        // The first column is the start of the file, and the last is as near to its end
        // as a seek goes: a second short of it.
        click_at(&mut player, 0, 13);
        assert!(position(&player) < 1.0);
        click_at(&mut player, 79, 13);
        let at = position(&player);
        assert!((99.0..99.1).contains(&at), "at {at}");

        // A pause is kept, and the place moves all the same.
        player.toggle();
        click_at(&mut player, 20, 13);
        assert!(player.deck.paused);
        assert!(is_at(&player, 25.625), "at {}", position(&player));
    }

    /// Click the left button on column `x` of line `y`.
    fn click_at(player: &mut Player, x: u32, y: u32) {
        mouse(player, MouseDid::Down(Button::Left), x, y);
        mouse(player, MouseDid::Up(Button::Left), x, y);
    }

    #[test]
    fn with_the_button_held_the_place_goes_along_with_the_mouse() {
        let mut player = player(&["a", "b", "c"]);
        player.page = 10;
        player.play(0);
        player.toggle();
        mouse(&mut player, MouseDid::Down(Button::Left), 8, 13);
        assert!(is_at(&player, 10.625), "at {}", position(&player));

        // The mouse moves on at once. The sound does not start again for every column it
        // comes over: it goes where the mouse is when it is next due to.
        mouse(&mut player, MouseDid::Dragged(Button::Left), 9, 13);
        mouse(&mut player, MouseDid::Dragged(Button::Left), 40, 13);
        player.scrub.as_mut().expect("held").sought = Instant::now() + Duration::from_secs(60);
        player.scrub_along();
        assert!(is_at(&player, 10.625), "it went there before it was due to");
        player.scrub.as_mut().expect("held").sought = Instant::now() - SCRUB_PERIOD;
        player.scrub_along();
        assert!(is_at(&player, 50.625), "at {}", position(&player));
        assert_eq!(player.scrub.expect("held").wanted, None);

        // It follows the mouse off the line too, over the list, where nothing is clicked.
        player.scrub.as_mut().expect("held").sought = Instant::now() + Duration::from_secs(60);
        mouse(&mut player, MouseDid::Dragged(Button::Left), 60, 4);
        let wanted = player.scrub.expect("held").wanted.expect("a place");
        assert!((wanted - 75.625).abs() < 1e-6, "wanted {wanted}");
        assert!(is_at(&player, 50.625), "it went there before it was due to");
        assert_eq!(player.scroll.cursor, 0);
        // Where the button is let go is where the sound ends up, due or not.
        mouse(&mut player, MouseDid::Up(Button::Left), 16, 4);
        assert!(is_at(&player, 20.625), "at {}", position(&player));
        assert_eq!(player.scrub, None);
        assert_eq!(loaded(&player), Some("A"), "the list took the button");

        // Nothing is left over for the next time round.
        player.scrub_along();
        assert!(is_at(&player, 20.625), "at {}", position(&player));
    }

    /// The number of the decode that is under way: it goes up with every start of the
    /// sound.
    fn starts(player: &Player) -> u64 {
        player.deck.audio.review_peek().current
    }

    #[test]
    fn a_click_on_the_bar_starts_the_sound_once_and_not_once_for_each_way_of_the_button() {
        let mut player = player(&["a"]);
        player.play(0);
        let before = starts(&player);
        click_at(&mut player, 39, 13);
        assert_eq!(starts(&player), before + 1);
        // The button that comes up somewhere else goes there.
        mouse(&mut player, MouseDid::Down(Button::Left), 20, 13);
        mouse(&mut player, MouseDid::Up(Button::Left), 60, 13);
        assert_eq!(starts(&player), before + 3);
        assert_eq!(player.deck.began_at, 75.625);
        // And a second click on the same place goes there again.
        click_at(&mut player, 60, 13);
        assert_eq!(starts(&player), before + 4);
    }

    #[test]
    fn a_track_on_the_net_goes_to_where_the_button_is_let_go_and_nowhere_on_the_way() {
        let mut player = player_of(&[RICK], net::testing::answering(site));
        player.play(0);
        ask_the_site(&player);
        player.settle();
        player.toggle();
        // 213 seconds on a line of eighty columns.
        mouse(&mut player, MouseDid::Down(Button::Left), 8, 13);
        let down = player.deck.began_at;
        assert!((down - 22.63).abs() < 0.01, "at {down}");
        let before = starts(&player);
        for x in [9, 20, 40, 60] {
            mouse(&mut player, MouseDid::Dragged(Button::Left), x, 13);
            player.scrub.as_mut().expect("held").sought = Instant::now() - SCRUB_PERIOD;
            player.scrub_along();
        }
        assert_eq!(starts(&player), before, "the site was gone to on the way");
        assert_eq!(player.deck.began_at, down);
        mouse(&mut player, MouseDid::Up(Button::Left), 60, 13);
        assert_eq!(starts(&player), before + 1);
        assert!(
            (player.deck.began_at - 161.08).abs() < 0.01,
            "at {}",
            player.deck.began_at
        );
    }

    #[test]
    fn a_file_with_no_stated_length_has_no_place_on_the_line() {
        let mut player = player(&["endless"]);
        player.play(0);
        player.toggle();
        player.deck.clock.seek(30.0);
        click_at(&mut player, 60, 13);
        assert!(is_at(&player, 30.0), "at {}", position(&player));
        assert_eq!(player.scrub, None);
        // Nor has a player with nothing loaded.
        player.stop();
        click_at(&mut player, 60, 13);
        assert_eq!(loaded(&player), None);
        assert_eq!(player.scrub, None);
    }

    #[test]
    fn a_click_on_the_title_in_the_bar_stops_the_sound_and_starts_it() {
        let mut player = player(&["a", "b"]);
        player.page = 10;
        player.play(0);
        click_at(&mut player, 5, 14);
        assert!(player.deck.paused);
        click_at(&mut player, 70, 14);
        assert!(!player.deck.paused);
        assert_eq!(loaded(&player), Some("A"));

        // With nothing loaded it starts the file under the cursor, as the space bar does.
        player.stop();
        player.move_cursor(1);
        click_at(&mut player, 5, 14);
        assert_eq!(loaded(&player), Some("B"));
    }

    #[test]
    fn the_wheel_over_the_bar_is_the_volume() {
        let names: Vec<String> = (0..40).map(|n| format!("file{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut player = player(&names);
        player.page = 10;
        player.deck.volume = 50;
        mouse(&mut player, MouseDid::WheelUp, 10, 13);
        mouse(&mut player, MouseDid::WheelUp, 10, 14);
        assert_eq!(player.deck.volume, 60);
        mouse(&mut player, MouseDid::WheelDown, 10, 14);
        assert_eq!(player.deck.volume, 55);
        assert_eq!(player.scroll, Scroll::default(), "the list moved with it");
        // Over the list it moves the list, and the volume stays.
        mouse(&mut player, MouseDid::WheelDown, 10, 12);
        mouse(&mut player, MouseDid::WheelDown, 10, 5);
        assert_eq!(player.deck.volume, 55);
        assert_eq!(player.scroll.top, 6);
    }

    #[test]
    fn the_bar_is_the_bar_whatever_lies_over_the_playlist() {
        let mut player = player(&["a", "b"]);
        player.page = 10;
        player.play(0);
        // The list of keys is up. A click on the bar is for the bar, and leaves it up.
        player.help = Some(0);
        click_at(&mut player, 39, 13);
        let at = position(&player);
        assert!((49.3..49.5).contains(&at), "at {at}");
        click_at(&mut player, 5, 14);
        assert!(player.deck.paused);
        assert_eq!(player.help, Some(0));

        // A terminal of two lines has no room for the bar: its last lines are the list.
        player.help = None;
        let tiny = (80, 2);
        for did in [MouseDid::Down(Button::Left), MouseDid::Up(Button::Left)] {
            player.mouse(Mouse { did, x: 5, y: 1 }, tiny, true);
        }
        assert_eq!(loaded(&player), Some("B"));
        assert!(!player.deck.paused, "a click on a file ends a pause");
    }

    #[test]
    fn over_a_visual_the_mouse_is_the_volume_the_next_visual_and_the_way_back() {
        let mut player = player(&["a", "b"]);
        player.page = 10;
        player.play(0);
        player.visual = true;
        player.deck.volume = 50;
        // The wheel is the volume wherever it is turned.
        assert_eq!(mouse(&mut player, MouseDid::WheelUp, 40, 5), None);
        assert_eq!(mouse(&mut player, MouseDid::WheelUp, 40, 13), None);
        assert_eq!(mouse(&mut player, MouseDid::WheelDown, 40, 0), None);
        assert_eq!(player.deck.volume, 55);
        assert_eq!(player.scroll, Scroll::default());

        // A click on the picture comes to the key for the next visual, and the right
        // button to the key that goes back to the playlist. Letting go comes to nothing.
        let left = MouseDid::Down(Button::Left);
        assert_eq!(mouse(&mut player, left, 40, 5), Some(Key::Char('v')));
        assert_eq!(mouse(&mut player, MouseDid::Up(Button::Left), 40, 5), None);
        let right = MouseDid::Down(Button::Right);
        assert_eq!(mouse(&mut player, right, 40, 5), Some(Key::Escape));
        assert_eq!(
            loaded(&player),
            Some("A"),
            "a click on the picture played a file"
        );
        assert_eq!(player.scroll.cursor, 0);

        // The bar is the bar while it is up.
        assert_eq!(mouse(&mut player, left, 39, 13), None);
        mouse(&mut player, MouseDid::Up(Button::Left), 39, 13);
        let at = position(&player);
        assert!((49.3..49.5).contains(&at), "at {at}");
        assert_eq!(mouse(&mut player, left, 5, 14), None);
        assert!(player.deck.paused);

        // While it is not, its two lines are picture like the rest.
        let hidden =
            |player: &mut Player, did, y| player.mouse(Mouse { did, x: 39, y }, SIZE, false);
        assert_eq!(hidden(&mut player, left, 13), Some(Key::Char('v')));
        assert_eq!(hidden(&mut player, left, 14), Some(Key::Char('v')));
        assert!(
            player.deck.paused,
            "a click on the picture started the sound"
        );
        assert_eq!(hidden(&mut player, MouseDid::WheelUp, 14), None);
        assert_eq!(player.deck.volume, 60);
    }

    #[test]
    fn every_key_named_on_a_note_line_is_a_key_or_two() {
        for keys in [
            LIST_KEYS,
            FILTERED_KEYS,
            BROWSER_KEYS,
            PICKER_KEYS,
            HELP_KEYS,
        ] {
            for (name, does) in keys {
                assert!(
                    key_named(name).is_some() || *name == "↑ ↓",
                    "{name} ({does}) is no key"
                );
            }
        }
        assert_eq!(key_named("enter"), Some(Key::Enter));
        assert_eq!(key_named("space"), Some(Key::Char(' ')));
        assert_eq!(key_named("?"), Some(Key::Char('?')));
        assert_eq!(key_named("→"), Some(Key::Right));
        assert_eq!(key_named("↑ ↓"), None);
        assert_eq!(key_named(""), None);
    }

    #[test]
    fn a_click_on_a_key_named_on_the_bottom_line_is_that_key_pressed() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a", "b"]);
        player.page = 10;
        player.play(0);
        // The note is on line 12:
        // " enter play   space pause   a add   u url   / filter   ? keys   tab visual   q quit ".
        let left = MouseDid::Down(Button::Left);
        assert_eq!(mouse(&mut player, left, 2, 12), Some(Key::Enter));
        assert_eq!(
            mouse(&mut player, left, 9, 12),
            Some(Key::Enter),
            "what it does"
        );
        assert_eq!(mouse(&mut player, left, 14, 12), Some(Key::Char(' ')));
        assert_eq!(mouse(&mut player, left, 28, 12), Some(Key::Char('a')));
        assert_eq!(mouse(&mut player, left, 36, 12), Some(Key::Char('u')));
        assert_eq!(mouse(&mut player, left, 44, 12), Some(Key::Char('/')));
        assert_eq!(mouse(&mut player, left, 55, 12), Some(Key::Char('?')));
        assert_eq!(mouse(&mut player, left, 64, 12), Some(Key::Tab));
        // In eighty columns that is where the line ends: the next key does not fit whole,
        // is not named, and is not there to be clicked. In a wider terminal it is.
        assert_eq!(mouse(&mut player, left, 77, 12), None);
        let mut wide = |x: u32| {
            let click = Mouse {
                did: left,
                x,
                y: 12,
            };
            player.mouse(click, (120, SIZE.1), true)
        };
        assert_eq!(wide(77), Some(Key::Char('q')));
        assert_eq!(wide(86), Some(Key::Char('w')));
        assert_eq!(wide(95), Some(Key::Char('o')));
        assert_eq!(wide(104), Some(Key::Char('s')));
        assert_eq!(wide(112), Some(Key::Char('s')));
        // "l loop" would end past the 120th column.
        assert_eq!(wide(117), None);
        let wider = Mouse {
            did: left,
            x: 117,
            y: 12,
        };
        assert_eq!(
            player.mouse(wider, (140, SIZE.1), true),
            Some(Key::Char('l'))
        );
        let widest = Mouse {
            did: left,
            x: 127,
            y: 12,
        };
        assert_eq!(
            player.mouse(widest, (140, SIZE.1), true),
            Some(Key::Char('z'))
        );
        // Letting go there, and the right button, come to nothing.
        assert_eq!(mouse(&mut player, MouseDid::Up(Button::Left), 2, 12), None);
        assert_eq!(
            mouse(&mut player, MouseDid::Down(Button::Right), 2, 12),
            None
        );
        // Past the last of them there is nothing to click.
        assert_eq!(mouse(&mut player, left, 300, 12), None);

        // While the line tells of something that has just happened, it names no keys.
        player.say("something happened".into());
        assert_eq!(mouse(&mut player, left, 2, 12), None);
        player.news = None;
        // Nor while something is typed on it.
        player.over = Over::Filter;
        assert_eq!(mouse(&mut player, left, 2, 12), None);
        player.over = Over::Address("https://youtu.be/".into());
        assert_eq!(mouse(&mut player, left, 2, 12), None);
        // With a filter on, it names other keys: " esc end the filter  ".
        type_filter(&mut player, "a");
        player.over = Over::Nothing;
        assert_eq!(mouse(&mut player, left, 2, 12), Some(Key::Escape));

        // The folders have their own: " ↑ ↓ move   → open, mark   ← back   m mark ". The
        // columns clicked are within the same key however wide an arrow is taken to be:
        // a test runs in no locale, and libc then gives an arrow no width.
        player.end_filter();
        player.open_browser();
        assert_eq!(mouse(&mut player, left, 2, 12), None, "two keys in one");
        assert_eq!(mouse(&mut player, left, 12, 12), Some(Key::Right));
        assert_eq!(mouse(&mut player, left, 28, 12), Some(Key::Left));
        // And the list of keys has one, whatever lies under it.
        player.help = Some(0);
        assert_eq!(mouse(&mut player, left, 2, 12), Some(Key::Escape));
        assert_eq!(player.help, Some(0), "the click itself put it away");
        assert!(player.help_key(Key::Escape));
        assert_eq!(player.help, None);
    }

    #[test]
    fn a_file_that_is_held_goes_where_the_mouse_goes_and_is_not_played() {
        let mut player = player(&["a", "b", "c", "d", "e"]);
        player.page = 10;
        player.play(0);
        let (down, dragged, up) = (
            MouseDid::Down(Button::Left),
            MouseDid::Dragged(Button::Left),
            MouseDid::Up(Button::Left),
        );
        // The second file, down two lines.
        mouse(&mut player, down, 10, 3);
        mouse(&mut player, dragged, 11, 3);
        assert_eq!(
            names(&player),
            ["a", "b", "c", "d", "e"],
            "it has not left its line"
        );
        mouse(&mut player, dragged, 11, 4);
        assert_eq!(names(&player), ["a", "c", "b", "d", "e"]);
        mouse(&mut player, dragged, 11, 5);
        assert_eq!(names(&player), ["a", "c", "d", "b", "e"]);
        assert_eq!(player.scroll.cursor, 3, "the cursor goes with it");
        mouse(&mut player, up, 11, 5);
        assert_eq!(
            loaded(&player),
            Some("A"),
            "the file that was moved was played"
        );
        assert_eq!(player.grab, None);

        // Back up past where it came from, in one go. The file that plays is moved like
        // any other and goes on playing.
        mouse(&mut player, down, 10, 2);
        mouse(&mut player, dragged, 10, 6);
        assert_eq!(names(&player), ["c", "d", "b", "e", "a"]);
        assert_eq!(player.list.playing(), Some(4));
        mouse(&mut player, dragged, 10, 2);
        assert_eq!(names(&player), ["a", "c", "d", "b", "e"]);
        assert_eq!(player.list.playing(), Some(0));
        // It is back on the line it went down on, and it was moved all the same: no click.
        player.deck.clock.seek(50.0);
        mouse(&mut player, up, 10, 2);
        assert!(player.deck.position() >= 50.0, "the file was started again");

        // Under the last file there is no line to go to: it goes to the end.
        mouse(&mut player, down, 10, 2);
        mouse(&mut player, dragged, 10, 8);
        assert_eq!(names(&player), ["c", "d", "b", "e", "a"]);
        mouse(&mut player, up, 10, 8);
    }

    #[test]
    fn a_file_held_at_an_edge_of_the_list_is_pulled_on_a_line_at_a_time() {
        let names_of: Vec<String> = (0..40).map(|n| format!("file{n}")).collect();
        let names_of: Vec<&str> = names_of.iter().map(String::as_str).collect();
        let mut player = player(&names_of);
        player.page = 10;
        let (down, dragged, up) = (
            MouseDid::Down(Button::Left),
            MouseDid::Dragged(Button::Left),
            MouseDid::Up(Button::Left),
        );
        // The list is on lines 2 to 11, and its last two are its lower edge.
        mouse(&mut player, down, 10, 6);
        assert_eq!(player.scroll.cursor, 4);
        mouse(&mut player, dragged, 10, 10);
        assert_eq!(player.scroll.cursor, 4, "it waits to be pulled");
        // What the loop does every time round: nothing until it is time, then a line.
        let pull = |player: &mut Player, due: bool| {
            let pull = player
                .grab
                .as_mut()
                .expect("held")
                .pull
                .as_mut()
                .expect("pulled");
            pull.last = if due {
                Instant::now() - PULL_PERIOD
            } else {
                Instant::now() + Duration::from_secs(60)
            };
            player.pull_along();
        };
        pull(&mut player, true);
        assert_eq!(player.scroll.cursor, 5);
        pull(&mut player, false);
        assert_eq!(player.scroll.cursor, 5);
        // The mouse moving about at the edge, and past it over the bar, changes nothing:
        // the pull that is under way keeps its time, and is not due again for that.
        mouse(&mut player, dragged, 20, 11);
        mouse(&mut player, dragged, 20, 14);
        player.pull_along();
        assert_eq!(player.scroll.cursor, 5);
        for _ in 0..10 {
            pull(&mut player, true);
        }
        assert_eq!(player.scroll.cursor, 15);
        assert_eq!(player.list.get(15), Some(Path::new("/m/file4.mp3")));

        // The list is drawn again and follows the cursor. Back in the middle of what
        // shows, the file goes to the line the mouse is over and is pulled no more.
        player.scroll.settle(40, 10);
        assert_eq!(player.scroll.top, 8);
        mouse(&mut player, dragged, 20, 6);
        assert_eq!(player.scroll.cursor, 12);
        assert_eq!(player.grab.expect("held").pull, None);
        player.pull_along();
        assert_eq!(player.scroll.cursor, 12);

        // The upper edge pulls the other way, and letting go ends it.
        mouse(&mut player, dragged, 20, 0);
        pull(&mut player, true);
        pull(&mut player, true);
        assert_eq!(player.scroll.cursor, 10);
        mouse(&mut player, up, 20, 0);
        player.pull_along();
        assert_eq!(player.scroll.cursor, 10);
        assert_eq!(loaded(&player), None, "a file that was moved was played");
    }

    #[test]
    fn a_file_is_pulled_no_further_once_something_else_shows() {
        let names_of: Vec<String> = (0..40).map(|n| format!("file{n}")).collect();
        let names_of: Vec<&str> = names_of.iter().map(String::as_str).collect();
        let mut player = player(&names_of);
        player.page = 10;
        // A file is held at the lower edge, and a key brings up a visual.
        mouse(&mut player, MouseDid::Down(Button::Left), 10, 6);
        mouse(&mut player, MouseDid::Dragged(Button::Left), 10, 11);
        assert!(player.grab.expect("held").pull.is_some());
        player.visual = true;
        let overdue = |player: &mut Player| {
            let pull = player.grab.as_mut().expect("held").pull.as_mut();
            pull.expect("pulled").last = Instant::now() - PULL_PERIOD;
            player.pull_along();
        };
        overdue(&mut player);
        assert_eq!(player.scroll.cursor, 4, "it went on behind the visual");
        // The button comes up over the visual, and that is the end of it.
        mouse(&mut player, MouseDid::Up(Button::Left), 10, 11);
        assert_eq!(player.grab, None);
        player.visual = false;
        player.pull_along();
        assert_eq!(player.scroll.cursor, 4);

        // The same with the list of keys over the playlist.
        mouse(&mut player, MouseDid::Down(Button::Left), 10, 6);
        mouse(&mut player, MouseDid::Dragged(Button::Left), 10, 11);
        player.help = Some(0);
        overdue(&mut player);
        assert_eq!(player.scroll.cursor, 4);
    }

    #[test]
    fn with_a_filter_on_a_file_is_not_moved_by_the_mouse_either() {
        let mut player = player(&["apple", "berry", "apricot"]);
        player.page = 10;
        type_filter(&mut player, "ap");
        player.over = Over::Nothing;
        mouse(&mut player, MouseDid::Down(Button::Left), 10, 2);
        mouse(&mut player, MouseDid::Dragged(Button::Left), 10, 3);
        assert_eq!(names(&player), ["apple", "berry", "apricot"]);
        assert_eq!(
            news(&player),
            Some("a file is moved with the whole playlist showing: escape ends the filter")
        );
        // It says so once, and letting go plays nothing.
        player.news = None;
        mouse(&mut player, MouseDid::Dragged(Button::Left), 10, 2);
        mouse(&mut player, MouseDid::Dragged(Button::Left), 10, 3);
        assert_eq!(news(&player), None);
        mouse(&mut player, MouseDid::Up(Button::Left), 10, 3);
        assert_eq!(loaded(&player), None);
    }

    #[test]
    fn the_click_that_brings_the_window_to_the_front_does_nothing_more() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a", "b", "c"]);
        player.page = 10;
        player.play(0);
        let (down, up) = (MouseDid::Down(Button::Left), MouseDid::Up(Button::Left));

        // On a file, which a click would play.
        player.focus(true);
        click(&mut player, 4);
        assert_eq!(loaded(&player), Some("A"));
        assert_eq!(player.scroll.cursor, 0, "the cursor went to the line");
        assert_eq!(player.grab, None);
        // The next click is a click.
        click(&mut player, 4);
        assert_eq!(loaded(&player), Some("C"));

        // On the bar, on a key named on the bottom line, with the right button.
        player.focus(true);
        assert_eq!(mouse(&mut player, down, 5, 14), None);
        assert!(!player.deck.paused);
        player.focus(true);
        assert_eq!(mouse(&mut player, down, 2, 12), None);
        player.focus(true);
        assert_eq!(mouse(&mut player, down, 39, 13), None);
        assert_eq!(player.scrub, None);
        player.open_browser();
        player.focus(true);
        mouse(&mut player, MouseDid::Down(Button::Right), 5, 5);
        assert_eq!(player.at(), At::Browser);
        player.close_browser();
        // And on a visual, where a click goes on to the next.
        player.visual = true;
        player.focus(true);
        assert_eq!(mouse(&mut player, down, 5, 5), None);
        assert_eq!(mouse(&mut player, down, 5, 5), Some(Key::Char('v')));
        player.visual = false;

        // The wheel is no click, and a click some time after is meant.
        player.focus(true);
        mouse(&mut player, MouseDid::WheelUp, 5, 14);
        player.front_since = Some(Instant::now() - FRONT_CLICK);
        click(&mut player, 2);
        assert_eq!(loaded(&player), Some("A"));

        // A button that went down before the window was in front was no click on this,
        // and one that is held when the window goes to the back is let go of.
        mouse(&mut player, down, 5, 3);
        player.focus(true);
        mouse(&mut player, up, 5, 3);
        assert_eq!(loaded(&player), Some("A"));
        // Some time later.
        player.front_since = None;
        mouse(&mut player, down, 39, 13);
        assert!(player.scrub.is_some());
        player.focus(false);
        assert_eq!(player.scrub, None);
        assert_eq!(player.front_since, None);
    }

    #[test]
    fn a_click_puts_the_list_of_keys_away_and_does_nothing_else() {
        let mut player = player(&["a", "b", "c"]);
        player.page = 10;
        player.play(0);
        player.help = Some(0);
        click(&mut player, 4);
        assert_eq!(player.help, None);
        assert_eq!(
            loaded(&player),
            Some("A"),
            "the click went through to the playlist"
        );
        assert_eq!(player.scroll.cursor, 0);
        player.help = Some(0);
        mouse(&mut player, MouseDid::Down(Button::Right), 5, 5);
        assert_eq!(player.help, None);
    }

    #[test]
    fn the_wheel_moves_the_playlist_at_once_and_the_cursor_only_when_it_must() {
        let names: Vec<String> = (0..40).map(|n| format!("file{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut player = player(&names);
        // Ten lines of the playlist are on screen.
        player.page = 10;
        player.take_changed();
        assert_eq!(mouse(&mut player, MouseDid::WheelDown, 5, 5), None);
        assert_eq!(player.scroll, Scroll { cursor: 5, top: 3 });
        assert!(player.take_changed(), "the screen has to show it");
        mouse(&mut player, MouseDid::WheelUp, 5, 5);
        mouse(&mut player, MouseDid::WheelUp, 5, 5);
        assert_eq!(player.scroll, Scroll { cursor: 5, top: 0 });

        // With a filter on, it moves through what shows.
        type_filter(&mut player, "file1");
        assert_eq!(player.rows(), 11);
        mouse(&mut player, MouseDid::WheelDown, 5, 5);
        assert_eq!(player.scroll.top, 1, "eleven lines leave one to move by");

        // Behind a visual the playlist stays where it is: the wheel is the volume there.
        player.end_filter();
        let before = player.scroll;
        player.visual = true;
        mouse(&mut player, MouseDid::WheelDown, 5, 5);
        assert_eq!(player.scroll, before);
    }

    #[test]
    fn the_wheel_moves_whatever_list_lies_over_the_playlist() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &[]);
        for n in 0..30 {
            scratch.written(&format!("Music/many/{n:02}.mp3"));
        }
        player.page = 10;

        // The browser of folders, in a folder of thirty files.
        player.open_browser();
        keys(&mut player, &[Key::Down, Key::Down, Key::Right]);
        let Over::Browser(browser) = &player.over else {
            panic!("the browser is not up");
        };
        assert_eq!(browser.entries().len(), 30, "in {:?}", browser.folder());
        mouse(&mut player, MouseDid::WheelDown, 0, 0);
        let Over::Browser(browser) = &player.over else {
            panic!("the browser is not up");
        };
        assert_eq!(browser.scroll, Scroll { cursor: 5, top: 3 });
        assert_eq!(
            player.scroll,
            Scroll::default(),
            "the playlist is behind it"
        );

        // The list of keys, over that.
        player.help = Some(0);
        mouse(&mut player, MouseDid::WheelDown, 0, 0);
        assert_eq!(player.help, Some(3));
        mouse(&mut player, MouseDid::WheelUp, 0, 0);
        mouse(&mut player, MouseDid::WheelUp, 0, 0);
        assert_eq!(player.help, Some(0), "the wheel put the list of keys away");
        let Over::Browser(browser) = &player.over else {
            panic!("the browser is not up");
        };
        assert_eq!(
            browser.scroll.top, 3,
            "the wheel went through to the browser"
        );
    }

    /// A player whose home folder is `scratch`, with music in it to find.
    fn player_at_home(scratch: &Scratch, names: &[&str]) -> Player {
        for name in [
            "Music/album/1 one.mp3",
            "Music/album/2 two.mp3",
            "Music/album/bad.mp3",
            "Music/album/cover.jpg",
            "Music/loose.ogg",
        ] {
            scratch.written(name);
        }
        scratch.folder("Music/empty");
        let mut player = player(names);
        player.places = Places {
            playlists: Some(scratch.path().join("data/playlists")),
            state: Some(scratch.path().join("state")),
            home: Some(scratch.path().to_path_buf()),
        };
        player
    }

    fn keys(player: &mut Player, keys: &[Key]) {
        for &key in keys {
            assert!(player.browser_key(key), "the browser did not take {key:?}");
        }
    }

    #[test]
    fn enter_on_an_empty_playlist_brings_up_the_folders_and_music_from_them_plays() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &[]);
        assert_eq!(player.at(), At::List);
        player.enter();
        assert_eq!(player.at(), At::Browser);
        // It starts where music is most likely to be. Into the album, mark two files there,
        // back out, and mark the loose file too.
        keys(
            &mut player,
            &[
                Key::Right,
                Key::Right,
                Key::Right,
                Key::Left,
                Key::End,
                Key::Char('m'),
            ],
        );
        keys(&mut player, &[Key::Enter]);
        assert_eq!(player.at(), At::List);
        let music = scratch.path().join("Music");
        assert_eq!(
            player.list.tracks(),
            [
                music.join("album/1 one.mp3"),
                music.join("album/2 two.mp3"),
                music.join("loose.ogg")
            ]
        );
        // With nothing playing, what was added starts at once.
        assert_eq!(loaded(&player), Some("1 ONE"));
        assert_eq!(news(&player), Some("added 3 files"));
        assert_eq!(player.places.last_folder(), Some(music));
    }

    #[test]
    fn music_added_while_a_file_plays_goes_to_the_end_and_waits_its_turn() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a", "b"]);
        player.start_at(0, 0.0);
        // Enter plays in a playlist that has files, so another key brings up the folders.
        player.enter();
        assert_eq!(player.at(), At::List);
        player.open_browser();
        // A folder under the cursor is taken whole when nothing is marked.
        keys(&mut player, &[Key::Enter]);
        assert_eq!(player.list.len(), 5);
        assert_eq!(loaded(&player), Some("A"), "what was playing was cut off");
        assert_eq!(
            player.scroll.cursor, 2,
            "the cursor is not on what was added"
        );
        assert_eq!(news(&player), Some("added 3 files"));
        assert_eq!(
            player.list.get(4),
            Some(scratch.path().join("Music/album/bad.mp3").as_path())
        );
    }

    #[test]
    fn a_folder_without_music_adds_nothing_and_the_browser_stays() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &[]);
        player.open_browser();
        keys(&mut player, &[Key::Down, Key::Enter]);
        assert_eq!(player.at(), At::Browser);
        assert_eq!(player.list.len(), 0);
        assert_eq!(news(&player), Some("there is no music in ~/Music/empty"));
        // Inside it there is nothing under the cursor at all.
        keys(&mut player, &[Key::Right, Key::Enter]);
        assert_eq!(news(&player), Some("there is nothing here to add"));
        // Escape leaves without adding, and where the browser was is remembered all the same.
        keys(&mut player, &[Key::Escape]);
        assert_eq!(player.at(), At::List);
        assert_eq!(
            player.places.last_folder(),
            Some(scratch.path().join("Music/empty"))
        );
        player.open_browser();
        let Over::Browser(browser) = &player.over else {
            panic!("the browser is not up");
        };
        assert_eq!(browser.folder(), scratch.path().join("Music/empty"));
    }

    #[test]
    fn the_browser_leaves_the_keys_of_the_player_alone() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a"]);
        // With no browser up, no key is the browser's.
        assert!(!player.browser_key(Key::Up));
        player.open_browser();
        for key in [
            Key::Char(' '),
            Key::Char('n'),
            Key::Char('q'),
            Key::Char('+'),
        ] {
            assert!(!player.browser_key(key), "the browser took {key:?}");
        }
        // Tab is taken and does nothing: a visual would leave the browser up behind it.
        keys(&mut player, &[Key::Tab]);
        assert_eq!(player.at(), At::Browser);
        // A visual and the browser are never up together.
        keys(&mut player, &[Key::Escape]);
        player.visual = true;
        assert_eq!(player.at(), At::Visual);
    }

    /// The names of the files in the playlist, in order.
    fn names(player: &Player) -> Vec<String> {
        let tracks = player.list.tracks().iter();
        tracks.map(|path| tags::stem(path).into_owned()).collect()
    }

    /// The names of the files that show, in order.
    fn showing(player: &Player) -> Vec<String> {
        let places = (0..player.rows()).filter_map(|row| player.track_at(row));
        let paths = places.filter_map(|place| player.list.get(place));
        paths.map(|path| tags::stem(path).into_owned()).collect()
    }

    fn type_filter(player: &mut Player, typed: &str) {
        player.over = Over::Filter;
        for letter in typed.chars() {
            assert!(player.filter_key(Key::Char(letter)));
        }
    }

    #[test]
    fn a_file_that_is_removed_leaves_the_cursor_on_the_one_that_came_after() {
        let mut player = player(&["a", "b", "c", "d"]);
        player.start_at(0, 0.0);
        player.move_cursor(2);
        player.remove_under_cursor();
        assert_eq!(names(&player), ["a", "b", "d"]);
        assert_eq!(player.under_cursor(), Some(2), "the cursor is not on d");
        assert_eq!(loaded(&player), Some("A"), "what was playing was cut off");
        assert_eq!(news(&player), Some("removed c"));
        // The last line of the list: the cursor has to come up with the list.
        player.remove_under_cursor();
        assert_eq!(names(&player), ["a", "b"]);
        assert_eq!(player.under_cursor(), Some(1));
        // A file before the one playing: that one moves up and plays on.
        player.play(1);
        player.move_cursor(-1);
        player.remove_under_cursor();
        assert_eq!(names(&player), ["b"]);
        assert_eq!(player.list.playing(), Some(0));
        assert_eq!(loaded(&player), Some("B"));
    }

    #[test]
    fn removing_the_file_that_plays_goes_on_to_the_next_that_will() {
        let mut player = player(&["a", "b", "bad", "d"]);
        player.play(1);
        player.remove_under_cursor();
        assert_eq!(names(&player), ["a", "bad", "d"]);
        // The bad one that moved up into its place is passed over.
        assert_eq!(loaded(&player), Some("D"));
        assert_eq!(player.list.playing(), Some(2));
        assert_eq!(
            player.under_cursor(),
            Some(2),
            "the cursor did not go along"
        );
        // A pause is kept: the next one is loaded and waits.
        player.toggle();
        player.move_cursor(-2);
        player.play(0);
        player.toggle();
        assert!(player.deck.paused);
        player.remove_under_cursor();
        assert_eq!(names(&player), ["bad", "d"]);
        assert_eq!(loaded(&player), Some("D"));
        assert!(player.deck.paused);
        // The cursor went along to `d`. With that gone too there is nothing after it that
        // will play, and the playing stops, pause and all.
        player.remove_under_cursor();
        assert_eq!(names(&player), ["bad"]);
        assert_eq!(loaded(&player), None);
        assert_eq!(player.list.playing(), None);
        assert!(!player.deck.paused);
    }

    #[test]
    fn removing_the_last_file_that_plays_stops_the_sound() {
        let mut player = player(&["a", "b"]);
        player.play(1);
        player.remove_under_cursor();
        assert_eq!(names(&player), ["a"]);
        assert_eq!(player.list.playing(), None);
        assert_eq!(loaded(&player), None);
        // And the very last file of all.
        player.play(0);
        player.remove_under_cursor();
        assert!(names(&player).is_empty());
        assert_eq!(loaded(&player), None);
        assert_eq!(player.under_cursor(), None);
        // There is nothing left to remove, and nothing comes of trying.
        player.remove_under_cursor();
        player.shift_under_cursor(true);
        assert_eq!(player.rows(), 0);
    }

    #[test]
    fn a_file_is_moved_with_the_cursor_on_it_and_goes_on_playing() {
        let mut player = player(&["a", "b", "c"]);
        player.play(0);
        player.shift_under_cursor(true);
        assert_eq!(names(&player), ["b", "a", "c"]);
        assert_eq!(player.scroll.cursor, 1);
        assert_eq!(player.list.playing(), Some(1));
        assert_eq!(loaded(&player), Some("A"));
        player.shift_under_cursor(true);
        player.shift_under_cursor(true);
        assert_eq!(names(&player), ["b", "c", "a"], "past the end of the list");
        assert_eq!(player.scroll.cursor, 2);
        // What plays after it is what comes after it now: nothing.
        assert!(!player.next());
        player.shift_under_cursor(false);
        assert_eq!(names(&player), ["b", "a", "c"]);
        assert!(player.next());
        assert_eq!(loaded(&player), Some("C"));
    }

    #[test]
    fn z_puts_back_a_file_that_was_removed_and_shift_z_takes_it_out_again() {
        let mut player = player(&["a", "b", "c", "d"]);
        player.start_at(0, 0.0);
        player.move_cursor(2);
        player.remove_under_cursor();
        player.move_cursor(-2);
        player.step(true);
        assert_eq!(names(&player), ["a", "b", "c", "d"]);
        assert_eq!(
            player.under_cursor(),
            Some(2),
            "the cursor is not on what came back"
        );
        assert_eq!(news(&player), Some("put back c"));
        assert_eq!(loaded(&player), Some("A"), "what was playing was cut off");
        assert_eq!(player.list.playing(), Some(0));
        player.step(true);
        assert_eq!(news(&player), Some("there is nothing to take back"));
        player.move_cursor(-2);
        player.step(false);
        assert_eq!(names(&player), ["a", "b", "d"]);
        assert_eq!(player.under_cursor(), Some(2));
        assert_eq!(news(&player), Some("removed c again"));
        player.step(false);
        assert_eq!(news(&player), Some("there is nothing to make again"));
        assert_eq!(loaded(&player), Some("A"));
    }

    #[test]
    fn the_file_playing_comes_back_to_wait_its_turn_and_taken_out_again_gives_way() {
        let mut player = player(&["a", "b", "c"]);
        player.play(1);
        player.remove_under_cursor();
        assert_eq!(loaded(&player), Some("C"));
        player.step(true);
        assert_eq!(names(&player), ["a", "b", "c"]);
        assert_eq!(loaded(&player), Some("C"), "what plays plays on");
        assert_eq!(player.list.playing(), Some(2));
        // Played again, and taken out again: the next plays in its place, as with d.
        player.play(1);
        player.step(false);
        assert_eq!(names(&player), ["a", "c"]);
        assert_eq!(loaded(&player), Some("C"));
        assert_eq!(player.list.playing(), Some(1));

        // With nothing to come after it, the playing stops.
        let mut player = self::player(&["a", "b"]);
        player.play(1);
        player.remove_under_cursor();
        player.step(true);
        assert_eq!(loaded(&player), None, "it is put back, not played");
        player.play(1);
        player.step(false);
        assert_eq!(names(&player), ["a"]);
        assert_eq!(loaded(&player), None);
        assert_eq!(player.list.playing(), None);
    }

    #[test]
    fn a_file_put_back_after_the_one_playing_is_lined_up_to_follow_it() {
        let mut player = near_the_end(&["a", "b", "c"]);
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));
        player.move_cursor(1);
        player.remove_under_cursor();
        player.follow();
        player.follow();
        assert_eq!(lined_up(&player), Some("C"));
        player.step(true);
        player.follow();
        player.follow();
        assert_eq!(lined_up(&player), Some("B"));
    }

    #[test]
    fn music_added_is_taken_out_whole_and_what_played_of_it_gives_way() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a", "b"]);
        player.play(0);
        player.open_browser();
        keys(&mut player, &[Key::Enter]);
        assert_eq!(names(&player), ["a", "b", "1 one", "2 two", "bad"]);
        player.step(true);
        assert_eq!(names(&player), ["a", "b"]);
        assert_eq!(news(&player), Some("took out the 3 files added"));
        assert_eq!(player.under_cursor(), Some(1));
        assert_eq!(loaded(&player), Some("A"));
        player.move_cursor(-1);
        player.step(false);
        assert_eq!(names(&player), ["a", "b", "1 one", "2 two", "bad"]);
        assert_eq!(news(&player), Some("added 3 files again"));
        assert_eq!(
            player.under_cursor(),
            Some(2),
            "the cursor is on the first of them"
        );
        assert_eq!(loaded(&player), Some("A"));
        // With a filter on, what is left shows, and made again they all show.
        type_filter(&mut player, "two");
        player.filter_key(Key::Enter);
        player.step(true);
        assert_eq!(player.rows(), 0);
        assert_eq!(player.filter, "two");
        player.step(false);
        assert_eq!(player.rows(), 5);
        assert_eq!(player.filter, "");
        // One of them playing goes with them, and what comes after them all plays: the
        // whole playlist is looped.
        player.looping = Looping::All;
        player.play(2);
        player.step(true);
        assert_eq!(loaded(&player), Some("A"));
        assert_eq!(player.list.playing(), Some(0));
        // Not looped, nothing comes after them, and the playing stops.
        player.step(false);
        player.looping = Looping::Off;
        player.play(3);
        player.step(true);
        assert_eq!(loaded(&player), None);
        assert_eq!(player.list.playing(), None);
    }

    #[test]
    fn a_file_carried_off_goes_back_in_one_go_whichever_way_it_went() {
        let mut player = player(&["a", "b", "c", "d", "e"]);
        player.page = 10;
        player.play(0);
        for _ in 0..3 {
            player.shift_under_cursor(true);
        }
        assert_eq!(names(&player), ["b", "c", "d", "a", "e"]);
        player.step(true);
        assert_eq!(names(&player), ["a", "b", "c", "d", "e"]);
        assert_eq!(player.under_cursor(), Some(0));
        assert_eq!(news(&player), Some("moved A back"));
        assert_eq!(player.list.playing(), Some(0));
        player.step(false);
        assert_eq!(names(&player), ["b", "c", "d", "a", "e"]);
        assert_eq!(news(&player), Some("moved A again"));
        assert_eq!(player.under_cursor(), Some(3));
        // With the mouse: down on the second file, over two lines, and up.
        let left = Button::Left;
        mouse(&mut player, MouseDid::Down(left), 10, 3);
        mouse(&mut player, MouseDid::Dragged(left), 10, 4);
        mouse(&mut player, MouseDid::Dragged(left), 10, 5);
        mouse(&mut player, MouseDid::Up(left), 10, 5);
        assert_eq!(names(&player), ["b", "d", "a", "c", "e"]);
        player.step(true);
        assert_eq!(names(&player), ["b", "c", "d", "a", "e"]);
        assert_eq!(player.under_cursor(), Some(1));
        player.step(true);
        assert_eq!(names(&player), ["a", "b", "c", "d", "e"]);
        assert_eq!(loaded(&player), Some("A"));
    }

    #[test]
    fn with_a_filter_on_a_file_put_back_shows_if_it_passes() {
        let mut player = player(&["a1", "a2", "b", "a3"]);
        type_filter(&mut player, "a");
        player.filter_key(Key::Enter);
        player.move_cursor(1);
        player.remove_under_cursor();
        assert_eq!(showing(&player), ["a1", "a3"]);
        player.step(true);
        assert_eq!(showing(&player), ["a1", "a2", "a3"]);
        assert_eq!(player.scroll.cursor, 1, "the cursor is not on it");
        assert_eq!(player.filter, "a", "the filter stays");
        // One that the filter hides comes back hidden, with the cursor on the next file
        // that shows.
        player.end_filter();
        player.scroll.cursor = 2;
        player.remove_under_cursor();
        type_filter(&mut player, "a");
        player.filter_key(Key::Enter);
        player.step(true);
        assert_eq!(names(&player), ["a1", "a2", "b", "a3"]);
        assert_eq!(showing(&player), ["a1", "a2", "a3"]);
        assert_eq!(player.under_cursor(), Some(3));

        // A move taken back with a filter on: what shows is what passes, where it is now.
        let mut player = self::player(&["a1", "b", "a2", "c"]);
        player.shift_under_cursor(true);
        player.shift_under_cursor(true);
        assert_eq!(names(&player), ["b", "a2", "a1", "c"]);
        type_filter(&mut player, "a");
        player.filter_key(Key::Enter);
        assert_eq!(showing(&player), ["a2", "a1"]);
        player.step(true);
        assert_eq!(names(&player), ["a1", "b", "a2", "c"]);
        assert_eq!(showing(&player), ["a1", "a2"]);
        assert_eq!(player.under_cursor(), Some(0));
    }

    #[test]
    fn the_cursor_goes_round_at_the_top_and_the_bottom_of_the_playlist() {
        let mut player = player(&["a", "b", "c", "d"]);
        player.page = 10;
        player.play(1);
        player.move_cursor(-1);
        player.step_cursor(false);
        assert_eq!(
            player.under_cursor(),
            Some(3),
            "up from the top is the bottom"
        );
        player.step_cursor(true);
        assert_eq!(
            player.under_cursor(),
            Some(0),
            "down from the bottom is the top"
        );
        // Anywhere else it is a step of one line.
        player.step_cursor(true);
        assert_eq!(player.under_cursor(), Some(1));
        player.step_cursor(false);
        assert_eq!(player.under_cursor(), Some(0));
        // A longer step stops at the ends, as page up and page down take it.
        player.move_cursor(-10);
        assert_eq!(player.under_cursor(), Some(0));
        player.move_cursor(10);
        player.move_cursor(10);
        assert_eq!(player.under_cursor(), Some(3));
        // It is the cursor alone that went round: what plays is what played.
        assert_eq!(player.list.playing(), Some(1));
        assert_eq!(loaded(&player), Some("B"));

        // A single file is top and bottom at once, and an empty playlist has neither.
        let mut player = self::player(&["a"]);
        player.step_cursor(true);
        player.step_cursor(false);
        assert_eq!(player.under_cursor(), Some(0));
        let mut player = self::player(&[]);
        player.step_cursor(false);
        player.step_cursor(true);
        assert_eq!(player.scroll.cursor, 0);
        assert_eq!(player.under_cursor(), None);
    }

    #[test]
    fn with_a_filter_on_the_cursor_goes_round_within_what_shows() {
        let mut player = player(&["a1", "b", "a2", "c", "a3", "d"]);
        player.page = 10;
        type_filter(&mut player, "a");
        // While the filter is being typed the arrows are the cursor's, and go round too.
        assert!(player.filter_key(Key::Up));
        assert_eq!(player.under_cursor(), Some(4), "a3 is the last that shows");
        assert!(player.filter_key(Key::Down));
        assert_eq!(player.under_cursor(), Some(0));
        // Page up and page down stop at the ends.
        player.filter_key(Key::PageUp);
        assert_eq!(player.under_cursor(), Some(0));
        player.filter_key(Key::PageDown);
        player.filter_key(Key::PageDown);
        assert_eq!(player.under_cursor(), Some(4));
        // With the filter kept, the cursor of the playlist does the same.
        player.filter_key(Key::Enter);
        player.step_cursor(true);
        assert_eq!(player.under_cursor(), Some(0));
        player.step_cursor(false);
        assert_eq!(player.under_cursor(), Some(4));
        // With the filter gone it goes round the whole list again: `d` comes after `a3`.
        player.end_filter();
        assert_eq!(player.under_cursor(), Some(4));
        player.step_cursor(true);
        assert_eq!(player.under_cursor(), Some(5));
        player.step_cursor(true);
        assert_eq!(player.under_cursor(), Some(0));
        // A filter that nothing passes leaves nothing to go round.
        type_filter(&mut player, "zzz");
        player.filter_key(Key::Up);
        player.filter_key(Key::Down);
        assert_eq!(player.under_cursor(), None);
    }

    #[test]
    fn the_cursor_goes_round_in_the_folders_and_in_the_saved_playlists() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["x"]);
        player.page = 10;
        let cursor = |player: &Player| match &player.over {
            Over::Browser(browser) => browser.scroll.cursor,
            Over::Picker(picker) => picker.scroll.cursor,
            _ => panic!("no list is up over the playlist"),
        };

        // The folder with the music has two folders and a file in it.
        player.open_browser();
        assert_eq!(cursor(&player), 0);
        keys(&mut player, &[Key::Up]);
        assert_eq!(cursor(&player), 2);
        keys(&mut player, &[Key::Down]);
        assert_eq!(cursor(&player), 0);
        keys(&mut player, &[Key::Char('k')]);
        assert_eq!(cursor(&player), 2);
        keys(&mut player, &[Key::Char('j')]);
        assert_eq!(cursor(&player), 0);
        // Page up and page down stop at the ends, and so does the step that a mark takes.
        keys(&mut player, &[Key::PageUp]);
        assert_eq!(cursor(&player), 0);
        keys(&mut player, &[Key::PageDown, Key::PageDown]);
        assert_eq!(cursor(&player), 2);
        keys(&mut player, &[Key::Char('m')]);
        assert_eq!(cursor(&player), 2);
        keys(&mut player, &[Key::Escape]);

        let folder = scratch.path().join("data/playlists");
        for name in ["one", "three", "two"] {
            let file = folder.join(format!("{name}.m3u8"));
            library::write_list(&file, &[PathBuf::from("/m/a.mp3")], &|_| None).unwrap();
        }
        player.open_picker();
        let Over::Picker(picker) = &player.over else {
            panic!("the saved playlists are not up");
        };
        let listed: Vec<&str> = picker
            .lists
            .iter()
            .map(|saved| saved.name.as_str())
            .collect();
        assert_eq!(listed, ["one", "three", "two"]);
        assert!(player.picker_key(Key::Up));
        assert_eq!(cursor(&player), 2);
        assert!(player.picker_key(Key::Down));
        assert_eq!(cursor(&player), 0);
        assert!(player.picker_key(Key::Char('k')));
        assert!(player.picker_key(Key::Char('j')));
        assert_eq!(cursor(&player), 0);
        player.picker_key(Key::PageUp);
        assert_eq!(cursor(&player), 0);
        player.picker_key(Key::PageDown);
        player.picker_key(Key::PageDown);
        assert_eq!(cursor(&player), 2);
        // Enter opens the one the cursor came round to.
        player.picker_key(Key::Home);
        player.picker_key(Key::Up);
        assert!(player.picker_key(Key::Enter));
        assert_eq!(player.list.saved().unwrap().name, "two");
    }

    #[test]
    fn typing_a_filter_narrows_the_playlist_with_every_letter() {
        let mut player = player(&["voodoo people", "cowgirl", "open up", "people get ready"]);
        player.move_cursor(2);
        type_filter(&mut player, "peo");
        assert_eq!(player.at(), At::Filter);
        assert_eq!(showing(&player), ["voodoo people", "people get ready"]);
        assert_eq!(
            player.scroll.cursor, 0,
            "the cursor is not on the first that passes"
        );
        assert_eq!(player.summary(), "2 of 4 files");
        // A second word narrows it further, wherever in the name it is.
        type_filter(&mut player, " voo");
        assert_eq!(showing(&player), ["voodoo people"]);
        // Taking letters back widens it again.
        for _ in 0..4 {
            player.filter_key(Key::Backspace);
        }
        assert_eq!(player.filter, "peo");
        assert_eq!(showing(&player), ["voodoo people", "people get ready"]);
        // Letters that are keys elsewhere are letters here.
        type_filter(&mut player, "q d");
        assert_eq!(player.filter, "peoq d");
        assert!(showing(&player).is_empty());
        assert_eq!(player.under_cursor(), None);
        assert_eq!(
            player.list.len(),
            4,
            "a letter of the filter removed a file"
        );
    }

    #[test]
    fn enter_keeps_the_filter_and_escape_ends_it() {
        let mut player = player(&["a1", "b", "a2", "c", "a3"]);
        type_filter(&mut player, "a");
        player.filter_key(Key::Down);
        player.filter_key(Key::Enter);
        // The keys are the playlist's again, and the list stays narrowed.
        assert_eq!(player.at(), At::List);
        assert!(
            !player.filter_key(Key::Char('x')),
            "the filter is still taking keys"
        );
        assert_eq!(showing(&player), ["a1", "a2", "a3"]);
        assert_eq!(player.under_cursor(), Some(2));
        // Enter then plays what the cursor is on, as it does without a filter.
        player.enter();
        assert_eq!(loaded(&player), Some("A2"));
        // Escape shows everything again, with the cursor on the file it was on.
        player.end_filter();
        assert_eq!(showing(&player).len(), 5);
        assert_eq!(player.under_cursor(), Some(2));
        assert_eq!(player.filter, "");
        assert_eq!(player.summary(), "5 files");

        // Escape while typing ends it too.
        type_filter(&mut player, "zzz");
        player.filter_key(Key::Escape);
        assert_eq!(player.at(), At::List);
        assert_eq!(showing(&player).len(), 5);
        // And a filter of nothing but spaces is no filter.
        type_filter(&mut player, "  ");
        player.filter_key(Key::Enter);
        assert_eq!(player.shown, None);
    }

    #[test]
    fn with_a_filter_on_only_what_shows_is_played() {
        let mut player = player(&["a1", "b", "a2", "c", "a3", "d"]);
        player.start_at(1, 0.0);
        type_filter(&mut player, "a");
        player.filter_key(Key::Enter);
        // From `b`, which does not show, the next is the first after it that does.
        assert!(player.next());
        assert_eq!(loaded(&player), Some("A2"));
        assert!(player.next());
        assert_eq!(loaded(&player), Some("A3"));
        assert!(!player.next(), "d does not show");
        player.previous();
        assert_eq!(loaded(&player), Some("A2"));
        // The last that shows ends, and that is the end of the playing.
        player.next();
        player.go_on();
        assert_eq!(loaded(&player), None);
        // The space bar starts again from the cursor, among what shows.
        player.toggle();
        assert_eq!(loaded(&player), Some("A1"));
        // With the filter gone the whole list plays again.
        player.end_filter();
        assert!(player.next());
        assert_eq!(loaded(&player), Some("B"));
    }

    #[test]
    fn a_file_is_removed_from_a_filtered_list_and_not_moved_in_one() {
        let mut player = player(&["a1", "b", "a2", "c"]);
        type_filter(&mut player, "a");
        player.filter_key(Key::Enter);
        player.move_cursor(1);
        player.shift_under_cursor(false);
        assert_eq!(names(&player), ["a1", "b", "a2", "c"]);
        assert!(
            news(&player)
                .unwrap()
                .starts_with("a file is moved with the whole")
        );
        // The file under the cursor goes, not the one on that line of the whole list.
        player.remove_under_cursor();
        assert_eq!(names(&player), ["a1", "b", "c"]);
        assert_eq!(showing(&player), ["a1"]);
        assert_eq!(player.under_cursor(), Some(0));
    }

    #[test]
    fn a_title_that_comes_in_late_is_filtered_like_the_rest() {
        let mut player = player(&["x", "y"]);
        // Nothing is read yet: the files go by their names, in small letters.
        type_filter(&mut player, "Y");
        player.filter_key(Key::Enter);
        assert_eq!(showing(&player), ["y"]);
        // Once its tags are read, a file passes by its title too.
        player
            .tags
            .set_bad(Path::new("/m/x.mp3"), "it is bad".into());
        player.sift_in_place();
        assert_eq!(showing(&player), ["y"]);
        assert_eq!(player.under_cursor(), Some(1));
    }

    #[test]
    fn adding_music_ends_a_filter_so_that_it_can_be_seen() {
        let mut player = player(&["a", "b"]);
        type_filter(&mut player, "b");
        player.filter_key(Key::Enter);
        player.add(vec!["/m/new.mp3".into()]);
        assert_eq!(player.shown, None);
        assert_eq!(player.filter, "");
        assert_eq!(player.under_cursor(), Some(2));
        assert_eq!(loaded(&player), Some("NEW"));
    }

    /// Type a name to save the playlist under, without pressing Enter.
    fn type_name(player: &mut Player, typed: &str) {
        for letter in typed.chars() {
            assert!(player.save_key(Key::Char(letter)));
        }
    }

    /// What is being typed as the name to save under.
    fn typed_name(player: &Player) -> Option<&str> {
        match &player.over {
            Over::Save(typed) => Some(typed),
            _ => None,
        }
    }

    #[test]
    fn saving_gives_the_playlist_a_name_and_a_file_of_its_own() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a", "b"]);
        assert_eq!(player.list.saved(), None);
        player.ask_for_name();
        assert_eq!(player.at(), At::Save);
        assert_eq!(typed_name(&player), Some(""), "it has no name to offer yet");
        // A space and a q are letters of the name here.
        type_name(&mut player, " late q");
        assert_eq!(
            player.name_hint(typed_name(&player).unwrap()),
            "a new playlist in ~/data/playlists"
        );
        assert!(player.save_key(Key::Enter));
        assert_eq!(player.at(), At::List);
        let file = scratch.path().join("data/playlists/late q.m3u8");
        assert_eq!(
            library::read_list(&file).unwrap().files,
            player.list.tracks()
        );
        let saved = player.list.saved().expect("it has a name now");
        assert_eq!((saved.name.as_str(), &saved.path), ("late q", &file));
        assert!(!player.list.changed());
        assert_eq!(news(&player), Some("saved late q: 2 files"));
    }

    #[test]
    fn saving_again_offers_the_name_it_has_and_writes_the_same_file() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a", "b", "c"]);
        player.ask_for_name();
        type_name(&mut player, "chill");
        player.save_key(Key::Enter);
        player.remove_under_cursor();
        assert!(player.list.changed());

        player.ask_for_name();
        assert_eq!(typed_name(&player), Some("chill"));
        assert_eq!(
            player.name_hint("chill"),
            "writes ~/data/playlists/chill.m3u8"
        );
        player.save_key(Key::Enter);
        assert!(!player.list.changed());
        let file = scratch.path().join("data/playlists/chill.m3u8");
        assert_eq!(library::read_list(&file).unwrap().files.len(), 2);
        assert_eq!(news(&player), Some("saved chill: 2 files"));

        // Under another name it is another playlist, and the first stays as it was.
        player.remove_under_cursor();
        player.ask_for_name();
        player.save_key(Key::Backspace);
        type_name(&mut player, "y");
        assert_eq!(typed_name(&player), Some("chily"));
        player.save_key(Key::Enter);
        assert_eq!(player.list.saved().unwrap().name, "chily");
        assert_eq!(library::read_list(&file).unwrap().files.len(), 2);
        let other = scratch.path().join("data/playlists/chily.m3u8");
        assert_eq!(library::read_list(&other).unwrap().files.len(), 1);
        // The name of the first one is taken, which is said before Enter is pressed.
        assert_eq!(
            player.name_hint(" chill "),
            "takes the place of the playlist saved under that name"
        );
    }

    #[test]
    fn a_name_that_will_not_do_is_not_saved_under() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a"]);
        player.ask_for_name();
        // No name at all.
        player.save_key(Key::Enter);
        assert_eq!(player.at(), At::Save, "it gave up on the name");
        assert_eq!(
            player.name_hint(""),
            "a playlist needs a name to be saved under"
        );
        type_name(&mut player, "a/b");
        player.save_key(Key::Enter);
        assert_eq!(player.at(), At::Save);
        assert_eq!(player.name_hint("a/b"), "a name cannot have a / in it");
        // Escape leaves without saving.
        player.save_key(Key::Escape);
        assert_eq!(player.at(), At::List);
        assert_eq!(player.list.saved(), None);
        assert!(
            !scratch.path().join("data").exists(),
            "something was written"
        );
        // With no typing going on, no key is a letter of a name.
        assert!(!player.save_key(Key::Char('x')));
    }

    #[test]
    fn with_no_home_folder_there_is_nowhere_to_save() {
        let mut player = player(&["a"]);
        player.ask_for_name();
        type_name(&mut player, "chill");
        let nowhere = "there is nowhere to save it: no home folder is known";
        assert_eq!(player.name_hint("chill"), nowhere);
        player.save_key(Key::Enter);
        assert_eq!(news(&player), Some(nowhere));
        assert_eq!(player.list.saved(), None);
        // And nothing to open.
        player.open_picker();
        assert!(player.picker_key(Key::Enter));
        assert_eq!(player.at(), At::Picker);
    }

    #[test]
    fn a_playlist_from_elsewhere_is_written_back_where_it_came_from() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a", "b"]);
        let elsewhere = scratch.path().join("lists/mix.m3u");
        library::write_list(&elsewhere, player.list.tracks(), &|_| None).unwrap();
        let mix = Saved {
            name: "mix".into(),
            path: elsewhere.clone(),
        };
        player.replace(player.list.tracks().to_vec(), Some(mix));
        player.remove_under_cursor();

        player.ask_for_name();
        assert_eq!(player.name_hint("mix"), "writes ~/lists/mix.m3u");
        player.save_key(Key::Enter);
        assert_eq!(library::read_list(&elsewhere).unwrap().files.len(), 1);
        assert!(
            !scratch.path().join("data").exists(),
            "a copy went to the saved playlists"
        );
    }

    #[test]
    fn opening_a_saved_playlist_puts_it_in_place_of_this_one_and_plays_it() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["x", "y"]);
        let files = |names: &[&str]| -> Vec<PathBuf> {
            let paths = names.iter().map(|name| format!("/m/{name}.mp3"));
            paths.map(PathBuf::from).collect()
        };
        let folder = scratch.path().join("data/playlists");
        library::write_list(
            &folder.join("mix 10.m3u8"),
            &files(&["p", "q", "r"]),
            &|_| None,
        )
        .unwrap();
        library::write_list(&folder.join("mix 2.m3u8"), &files(&["bad", "k"]), &|_| None).unwrap();

        // Something is playing, paused, with a filter on.
        player.play(1);
        player.toggle();
        type_filter(&mut player, "y");
        player.filter_key(Key::Enter);

        player.open_picker();
        assert_eq!(player.at(), At::Picker);
        let Over::Picker(picker) = &player.over else {
            panic!("the saved playlists are not up");
        };
        let listed: Vec<&str> = picker
            .lists
            .iter()
            .map(|saved| saved.name.as_str())
            .collect();
        assert_eq!(listed, ["mix 2", "mix 10"]);
        assert_eq!(picker.counts, [Some(2), Some(3)]);
        // The keys of the player are still its own.
        assert!(!player.picker_key(Key::Char(' ')));
        assert!(!player.picker_key(Key::Char('q')));

        assert!(player.picker_key(Key::Enter));
        assert_eq!(player.at(), At::List);
        assert_eq!(names(&player), ["bad", "k"]);
        assert_eq!(player.list.saved().unwrap().name, "mix 2");
        assert!(!player.list.changed());
        // It plays from the top, over the file that will not, and the pause and the filter
        // of the playlist before it are gone.
        assert_eq!(loaded(&player), Some("K"));
        assert!(!player.deck.paused);
        assert_eq!(player.shown, None);
        assert_eq!(player.under_cursor(), Some(1));
        assert_eq!(news(&player), Some("opened mix 2: 2 files"));
    }

    #[test]
    fn a_saved_playlist_that_cannot_be_read_leaves_things_as_they_are() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["x", "y"]);
        let file = scratch.path().join("data/playlists/gone.m3u8");
        library::write_list(&file, &[], &|_| None).unwrap();
        player.play(0);
        player.open_picker();
        fs::remove_file(&file).unwrap();
        player.picker_key(Key::Enter);
        assert_eq!(player.at(), At::Picker);
        assert!(
            news(&player)
                .unwrap()
                .starts_with("gone could not be opened"),
            "{:?}",
            news(&player)
        );
        assert_eq!(names(&player), ["x", "y"]);
        assert_eq!(loaded(&player), Some("X"));
        // Escape leaves, and so does nothing else by itself.
        assert!(player.picker_key(Key::Tab));
        assert_eq!(player.at(), At::Picker);
        assert!(player.picker_key(Key::Escape));
        assert_eq!(player.at(), At::List);
    }

    #[test]
    fn an_empty_saved_playlist_opens_empty_and_stops_the_sound() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["x"]);
        let file = scratch.path().join("data/playlists/empty.m3u8");
        library::write_list(&file, &[], &|_| None).unwrap();
        player.play(0);
        player.open_picker();
        player.picker_key(Key::Enter);
        assert_eq!(player.list.len(), 0);
        assert_eq!(loaded(&player), None);
        assert_eq!(news(&player), Some("opened empty: no files"));
        // It is there to be filled: Enter brings up the folders, as in any empty playlist.
        player.enter();
        assert_eq!(player.at(), At::Browser);
    }

    #[test]
    fn a_playlist_opened_is_taken_back_and_what_played_before_plays_on_where_it_was() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["x", "y", "z"]);
        let folder = scratch.path().join("data/playlists");
        let files = [PathBuf::from("/m/p.mp3"), PathBuf::from("/m/q.mp3")];
        library::write_list(&folder.join("mix.m3u8"), &files, &|_| None).unwrap();
        let mine = Saved {
            name: "mine".into(),
            path: folder.join("mine.m3u8"),
        };
        player.list.set_saved(mine);
        player.play(1);
        player.deck.clock.seek(30.0);
        player.move_cursor(1);
        type_filter(&mut player, "y");
        player.filter_key(Key::Enter);
        player.open_picker();
        player.picker_key(Key::Enter);
        assert_eq!(names(&player), ["p", "q"]);
        assert_eq!(loaded(&player), Some("P"));
        // A filter on the one opened goes with it.
        type_filter(&mut player, "q");
        player.filter_key(Key::Enter);
        player.deck.clock.seek(12.0);
        player.step(true);
        assert_eq!(names(&player), ["x", "y", "z"]);
        assert_eq!(loaded(&player), Some("Y"));
        assert!(
            (position(&player) - 30.0).abs() < 0.5,
            "at {}",
            position(&player)
        );
        assert_eq!(player.list.playing(), Some(1));
        assert_eq!(player.shown, None, "all of it shows");
        assert_eq!(player.filter, "");
        assert_eq!(player.under_cursor(), Some(1));
        assert_eq!(player.list.saved().unwrap().name, "mine");
        assert!(!player.list.changed());
        assert_eq!(news(&player), Some("back to mine"));
        // Made again, the one opened plays on where it was, a pause and all.
        player.toggle();
        player.step(false);
        assert_eq!(names(&player), ["p", "q"]);
        assert_eq!(loaded(&player), Some("P"));
        assert!(
            (position(&player) - 12.0).abs() < 0.5,
            "at {}",
            position(&player)
        );
        assert!(player.deck.paused);
        assert_eq!(player.list.saved().unwrap().name, "mix");
        assert!(!player.list.changed());
        assert_eq!(news(&player), Some("opened mix again"));

        // Where nothing played, nothing plays when it comes back, and one with no name is
        // the one from before.
        let mut player = player_at_home(&scratch, &["x"]);
        player.open_picker();
        player.picker_key(Key::Enter);
        assert_eq!(loaded(&player), Some("P"));
        player.step(true);
        assert_eq!(names(&player), ["x"]);
        assert_eq!(loaded(&player), None);
        assert_eq!(player.list.playing(), None);
        assert_eq!(news(&player), Some("back to the playlist from before"));
        // One with no name is said to be the playlist.
        player.replace(vec![PathBuf::from("/m/n.mp3")], None);
        player.step(true);
        player.step(false);
        assert_eq!(news(&player), Some("opened the playlist again"));
        assert_eq!(names(&player), ["n"]);
    }

    #[test]
    fn the_list_of_keys_goes_over_anything_and_any_key_puts_it_away() {
        let scratch = Scratch::new();
        let mut player = player_at_home(&scratch, &["a"]);
        assert!(!player.help_key(Key::Char('x')), "it is not up yet");
        // Over the browser, with a mark made in it.
        player.open_browser();
        keys(&mut player, &[Key::Right, Key::Right]);
        player.help = Some(0);
        assert_eq!(player.at(), At::Help);
        // The keys that move through a list move through it.
        player.page = 5;
        for key in [Key::Down, Key::PageDown, Key::Up, Key::Char('j')] {
            assert!(player.help_key(key));
        }
        assert_eq!(player.help, Some(6));
        assert!(player.help_key(Key::Home));
        assert!(player.help_key(Key::PageUp));
        assert_eq!(player.help, Some(0));
        // To the end and on from there: it stays up, and goes no further than there is.
        for key in [Key::End, Key::Down, Key::PageDown, Key::Char('G')] {
            assert!(player.help_key(key));
            assert_eq!(player.at(), At::Help, "{key:?} put it away");
        }
        assert_eq!(player.help, Some(usize::MAX));
        assert!(player.help_key(Key::Char('g')));
        assert_eq!(player.help, Some(0));
        // Any other key puts it away and does nothing else: not even q quits from here.
        assert!(player.help_key(Key::Char('q')));
        assert_eq!(player.at(), At::Browser);
        let Over::Browser(browser) = &player.over else {
            panic!("the browser is gone");
        };
        assert_eq!(browser.marked().len(), 1, "the mark was lost");
        // Over a visual, it goes back to the visual.
        player.close_browser();
        player.visual = true;
        player.help = Some(0);
        assert_eq!(player.at(), At::Help);
        player.help_key(Key::Escape);
        assert_eq!(player.at(), At::Visual);
    }

    #[test]
    fn the_keys_are_set_out_in_one_column_or_two() {
        let narrow = help_columns(80);
        assert_eq!(narrow.len(), 1);
        let wide = help_columns(190);
        assert_eq!(wide.len(), 2);
        // Every key is in both, and the same number of them.
        let count = |columns: &[Vec<HelpLine>]| -> usize {
            let lines = columns.iter().flatten();
            lines
                .filter(|line| matches!(line, HelpLine::Key(..)))
                .count()
        };
        let keys: usize = KEYS.iter().map(|(_, keys)| keys.len()).sum();
        assert_eq!(count(&narrow), keys);
        assert_eq!(count(&wide), keys);
        // A column starts with where its keys are for, and has no empty line at its ends.
        for column in narrow.iter().chain(&wide) {
            assert!(matches!(column[0], HelpLine::Title(_)));
            assert_ne!(column.last(), Some(&HelpLine::Blank));
        }
        // No line is longer than half of the narrowest terminal with two columns, less the
        // one column that is kept free between the two.
        for (_, keys) in KEYS {
            for (key, does) in *keys {
                let long = 3 + 12 + does.chars().count() + 1;
                assert!(key.chars().count() <= 12, "{key}");
                assert!(long as u32 * 2 <= TWO_COLUMNS_FROM, "{key}: {does}");
            }
        }
    }

    #[test]
    fn the_report_names_only_so_many_skipped_files() {
        let names: Vec<String> = (0..40).map(|n| format!("bad{n}")).collect();
        let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
        names.push("good");
        let mut player = player(&names);
        assert!(player.start_at(0, 0.0));
        assert_eq!(loaded(&player), Some("GOOD"));
        assert_eq!(player.skipped, 40);
        assert_eq!(player.notes.len(), SKIPS_NAMED);
    }

    #[test]
    fn the_heading_adds_up_the_lengths_once_every_one_is_known() {
        let mut player = player(&["a", "bad", "c"]);
        assert_eq!(player.summary(), "3 files");
        player.start_at(0, 0.0);
        assert_eq!(player.summary(), "3 files", "one length is not known yet");
        player.next();
        player.next();
        // A file that cannot be played takes no time.
        assert_eq!(player.summary(), "3 files   3:20");
        assert_eq!(self::player(&["a"]).summary(), "1 file");
    }

    #[test]
    fn the_screen_is_out_of_date_after_a_change_and_when_news_runs_out() {
        let mut player = player(&["a", "b"]);
        assert!(player.take_changed(), "nothing has been drawn yet");
        assert!(!player.take_changed());
        player.start_at(0, 0.0);
        assert!(player.take_changed());
        assert!(!player.take_changed());
        player.say("something happened".into());
        assert!(player.take_changed());
        assert!(!player.take_changed());
        assert_eq!(news(&player), Some("something happened"));
        // Old news goes away by itself.
        player.news = Some(("something happened".into(), Instant::now()));
        assert!(player.take_changed());
        assert_eq!(news(&player), None);
    }

    #[test]
    fn the_visual_changes_by_itself_only_when_that_is_switched_on() {
        let mut auto = Auto::new(None, 1);
        assert!(!auto.on);
        assert!(!auto.due(1000.0, 5));
        // Switched on with the key, it uses the usual time.
        auto.toggle();
        assert!(auto.on);
        assert_eq!(auto.every, AUTO_EVERY);
        assert!(!auto.due(AUTO_EVERY - 1.0, 5));
        // Asked for on the command line, it starts switched on with the time given.
        let auto = Auto::new(Some(7.0), 1);
        assert!(auto.on);
        assert_eq!(auto.every, 7.0);
    }

    #[test]
    fn a_change_of_visual_waits_a_little_for_a_beat() {
        let mut auto = Auto::new(Some(10.0), 1);
        // Beats before the time is up change nothing.
        assert!(!auto.due(9.0, 1));
        assert!(!auto.due(0.5, 2));
        // The time is up, but there is no beat yet.
        assert!(!auto.due(1.0, 2));
        assert!(auto.due(0.1, 3), "it did not change on the beat");

        // With no beat at all, it changes anyway a little later.
        auto.restart();
        assert!(!auto.due(10.0 + AUTO_WAIT - 0.1, 3));
        assert!(auto.due(0.2, 3), "it waited for ever");

        // Switching it off and on again starts the time afresh.
        auto.toggle();
        auto.toggle();
        assert!(!auto.due(9.0, 9));
    }

    #[test]
    fn every_visual_has_its_turn_before_any_comes_again() {
        for seed in [1, 2, 0xDEAD_BEEF, 0] {
            let mut auto = Auto::new(Some(10.0), seed);
            let mut current = 3;
            let mut orders = Vec::new();
            for _ in 0..4 {
                // A round is all thirteen, but for the one showing when it starts if that
                // comes up first.
                let mut round = Vec::new();
                loop {
                    let next = auto.pick(current, 13);
                    assert_ne!(next, current, "the same visual twice running");
                    assert!(next < 13);
                    round.push(next);
                    current = next;
                    if auto.to_come.is_empty() {
                        break;
                    }
                }
                let mut seen = round.clone();
                seen.sort_unstable();
                seen.dedup();
                assert_eq!(seen.len(), round.len(), "a visual twice in {round:?}");
                assert!(round.len() >= 12, "a short round: {round:?}");
                orders.push(round);
            }
            assert_ne!(
                orders[0], orders[1],
                "the same order twice with seed {seed}"
            );
        }
        // With one visual there is nothing to change to, and with two it alternates.
        let mut auto = Auto::new(Some(10.0), 7);
        assert_eq!(auto.pick(0, 1), 0);
        assert_eq!(auto.pick(0, 2), 1);
        assert_eq!(auto.pick(1, 2), 0);
        assert_eq!(auto.pick(0, 2), 1);
    }

    #[test]
    fn the_report_says_what_was_played_and_how_fast() {
        let report = Report {
            started: 2,
            frames: 600,
            playing: Duration::from_secs(10),
            draw_total: Duration::from_millis(2400),
            draw_worst: Duration::from_millis(12),
            blitter: Blitter::Sextant,
            picture: (380, 150),
            terminal: (190, 50),
            sound: "alsa:default, 48000 Hz, 30 ms latency".into(),
            notes: vec!["skipped a.txt: there is no sound in it".into()],
        };
        let expected = "\
edm: played 2 files, 600 pictures at 60.0 a second
  sextant glyphs: 380x150 sub-pixels in 190x50 cells
  draw 4.0 ms average, 12.0 ms worst
  sound: alsa:default, 48000 Hz, 30 ms latency
note: skipped a.txt: there is no sound in it
";
        assert_eq!(report.to_string(), expected);
    }

    #[test]
    fn the_report_leaves_out_pictures_when_no_visual_was_shown() {
        let report = Report {
            started: 1,
            frames: 0,
            playing: Duration::ZERO,
            draw_total: Duration::ZERO,
            draw_worst: Duration::ZERO,
            blitter: Blitter::Sextant,
            picture: (380, 150),
            terminal: (190, 50),
            sound: "no device, 48000 Hz".into(),
            notes: Vec::new(),
        };
        assert_eq!(
            report.to_string(),
            "edm: played 1 file\n  sound: no device, 48000 Hz\n"
        );
    }

    #[test]
    fn things_are_counted_in_words() {
        assert_eq!(count_of(0, "file"), "no files");
        assert_eq!(count_of(1, "file"), "1 file");
        assert_eq!(count_of(1400, "file"), "1400 files");
    }
}

/// Review harness: the player with an engine that the test feeds and drains, keys pressed
/// at random, and what shows held against what sounds at every step.
#[cfg(test)]
mod review_fuzz {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;

    const RATE: f64 = 48_000.0;

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    const KINDS: [&str; 8] = [
        "long",
        "mid",
        "tiny",
        "endless",
        "liarshort",
        "liarlong",
        "mute",
        "bad",
    ];

    /// How long a file says it is, by its name. `None` for one that cannot be played.
    fn stated(name: &str) -> Option<Option<f64>> {
        Some(match name {
            n if n.starts_with("long") => Some(8.0),
            n if n.starts_with("mid") => Some(1.0),
            n if n.starts_with("tiny") => Some(0.02),
            n if n.starts_with("endless") => None,
            n if n.starts_with("liarshort") => Some(8.0),
            n if n.starts_with("liarlong") => Some(1.0),
            n if n.starts_with("mute") => Some(1.0),
            _ => return None,
        })
    }

    /// How many frames of sound a file holds, by its name.
    fn actual(name: &str) -> usize {
        let seconds = match name {
            n if n.starts_with("long") => 8.0,
            n if n.starts_with("mid") => 1.0,
            n if n.starts_with("tiny") => 0.02,
            n if n.starts_with("endless") => 1.5,
            n if n.starts_with("liarshort") => 1.0,
            n if n.starts_with("liarlong") => 3.0,
            _ => 0.0,
        };
        (seconds * RATE) as usize
    }

    fn made_up(path: &Path) -> Tag {
        let name = tags::stem(path);
        match stated(&name) {
            None => Tag::Bad("it is bad".into()),
            Some(duration) => Tag::Sound {
                title: Some(name.to_uppercase()),
                duration,
            },
        }
    }

    struct Rig {
        player: Player,
        rng: Rng,
        /// Frames delivered so far by each decode, and the decodes that are done.
        fed: HashMap<u64, usize>,
        done: HashSet<u64>,
        names: usize,
        loud: bool,
        /// The decodes that have had sound of theirs handed to the device, in that order.
        sounded: Vec<u64>,
        /// Times a step began with the sound gone over and the player not yet.
        between: usize,
        keys_between: usize,
        went: usize,
    }

    impl Rig {
        fn new(seed: u64, loud: bool) -> Self {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let audio = Audio::open_deaf();
            audio.review_faithful();
            let deck = Deck {
                analyzer: Analyzer::new(audio.rate()),
                audio,
                clock: Clock::new(),
                paused: false,
                volume: 100,
                loaded: None,
                lined_up: LinedUp::Nothing,
                began_at: 0.0,
            };
            let mut names = 0;
            let count = 2 + rng.below(8);
            let tracks: Vec<PathBuf> = (0..count).map(|_| name(&mut rng, &mut names)).collect();
            let tags = Tags::reading_with(Arc::new(made_up), 0);
            let net = Arc::new(net::testing::unasked());
            let places = Places::default();
            let mut player = Player::new(deck, tags, net, places, tracks, None, Vec::new());
            if rng.below(3) > 0 {
                for path in player.list.tracks().to_vec() {
                    player.tags.get_now(&path);
                }
            }
            player.start_at(0, 0.0);
            Self {
                player,
                rng,
                fed: HashMap::new(),
                done: HashSet::new(),
                names,
                loud,
                sounded: Vec::new(),
                between: 0,
                keys_between: 0,
                went: 0,
            }
        }

        fn say(&self, what: impl FnOnce() -> String) {
            if self.loud {
                eprintln!("  {}", what());
            }
        }

        /// The frames the decode numbered `generation` has to deliver in all.
        fn holds(&self, generation: u64) -> Option<usize> {
            let (path, start) = self.player.deck.audio.review_asked(generation)?;
            Some(actual(&tags::stem(&path)).saturating_sub((start * RATE) as usize))
        }

        fn decoders(&mut self) {
            let peek = self.player.deck.audio.review_peek();
            for generation in [Some(peek.current), peek.next].into_iter().flatten() {
                let Some(total) = self.holds(generation) else {
                    continue;
                };
                if self.done.contains(&generation) || self.rng.below(6) == 0 {
                    continue;
                }
                let most = [4096, 4096, 24_000][self.rng.below(3)];
                let fed = self.fed.entry(generation).or_default();
                if *fed < total {
                    let audio = &self.player.deck.audio;
                    *fed += audio.review_feed(generation, (total - *fed).min(most));
                }
                if *fed >= total {
                    self.player.deck.audio.review_finish(generation);
                    self.done.insert(generation);
                }
            }
        }

        fn device(&mut self) {
            let frames = [480, 480, 1024, 4800, 24_000][self.rng.below(5)];
            let latency = [0.0, 0.03, 0.09, 0.3][self.rng.below(4)];
            let deck = &mut self.player.deck;
            let before = deck.audio.review_peek();
            let take = deck
                .audio
                .review_render(frames, latency, &deck.clock.reporter());
            if take > 0 {
                let after = deck.audio.review_peek();
                let mut heard = Vec::new();
                if before.current != after.current
                    && (before.played > 0 || before.current_queued > 0)
                {
                    heard.push(before.current);
                }
                heard.push(after.current);
                for generation in heard {
                    if !self.sounded.contains(&generation) {
                        self.sounded.push(generation);
                    }
                }
            }
            // Time passes: as long as the buffer is.
            if !deck.paused {
                if take > 0 {
                    let heard = deck.audio.review_peek().handed_time - latency;
                    deck.clock.seek(heard);
                } else {
                    let now = deck.clock.now().unwrap_or(0.0);
                    deck.clock.seek(now + frames as f64 / RATE);
                }
            }
            if self.rng.below(2) == 0 {
                deck.audio.review_hasten_end();
            }
            if let Some(now) = deck.clock.now() {
                let mut sound = vec![0.0f32; deck.analyzer.input_len()];
                deck.audio.window(now + LOOKAHEAD, &mut sound);
            }
            self.say(|| format!("device: {frames} wanted, {take} taken, {latency} s late"));
        }

        fn near_playing(&mut self) {
            let by = self.rng.below(4) as isize - 1;
            let player = &mut self.player;
            if let Some(row) = player.list.playing().and_then(|at| player.row_of(at)) {
                let rows = player.rows().max(1) as isize;
                player.scroll.cursor = (row as isize + by).clamp(0, rows - 1) as usize;
            }
        }

        fn key(&mut self) {
            let pick = self.rng.below(100);
            match pick {
                0..=9 => {
                    self.say(|| "key: space".into());
                    self.player.toggle();
                }
                10..=17 => {
                    self.say(|| "key: n".into());
                    self.player.next();
                }
                18..=24 => {
                    self.say(|| "key: p".into());
                    self.player.previous();
                }
                25..=32 => {
                    self.say(|| "key: left".into());
                    self.player.deck.seek_by(-SEEK_STEP);
                }
                33..=42 => {
                    self.say(|| "key: right".into());
                    self.player.deck.seek_by(SEEK_STEP);
                }
                43..=50 => {
                    self.near_playing();
                    self.say(|| format!("key: enter on line {}", self.player.scroll.cursor));
                    self.player.enter();
                }
                51..=58 => {
                    // One line is an arrow, which goes round at the ends of the list.
                    // More are as page up and page down take them, and those stop there.
                    match self.rng.below(7) as isize - 3 {
                        -1 => self.player.step_cursor(false),
                        1 => self.player.step_cursor(true),
                        by => self.player.move_cursor(by),
                    }
                }
                59..=66 => {
                    self.near_playing();
                    self.say(|| format!("key: d on line {}", self.player.scroll.cursor));
                    self.player.remove_under_cursor();
                }
                67..=74 => {
                    self.near_playing();
                    let down = self.rng.below(2) == 0;
                    self.say(|| format!("key: J/K on line {}", self.player.scroll.cursor));
                    self.player.shift_under_cursor(down);
                }
                75..=82 => {
                    let letters = ['l', 'm', 't', 'e', 'i', '1', '2', 'o', 'n', 'g', 'a'];
                    let letter = letters[self.rng.below(letters.len())];
                    self.say(|| format!("key: / {letter}"));
                    self.player.over = Over::Filter;
                    if self.rng.below(4) == 0 {
                        self.player.filter_key(Key::Backspace);
                    } else {
                        self.player.filter_key(Key::Char(letter));
                    }
                    self.player.filter_key(Key::Enter);
                }
                83..=86 => {
                    self.say(|| "key: escape".into());
                    self.player.end_filter();
                }
                87..=90 => {
                    let count = 1 + self.rng.below(3);
                    let files = (0..count)
                        .map(|_| name(&mut self.rng, &mut self.names))
                        .collect();
                    self.say(|| format!("added {files:?}"));
                    self.player.add(files);
                }
                91..=92 => {
                    let count = self.rng.below(6);
                    let files: Vec<PathBuf> = (0..count)
                        .map(|_| name(&mut self.rng, &mut self.names))
                        .collect();
                    self.say(|| format!("opened {files:?}"));
                    self.player.replace(files, None);
                }
                93..=95 => {
                    self.say(|| "key: z".into());
                    let before = self.player.list.tracks().to_vec();
                    self.player.step(true);
                    let news = self.player.news.as_ref().map(|(news, _)| news.as_str());
                    let took = news != Some("there is nothing to take back");
                    if took && self.rng.below(3) == 0 {
                        self.say(|| "key: Z, at once".into());
                        self.player.step(false);
                        let after = self.player.list.tracks();
                        assert_eq!(after, before, "z and Z changed the playlist");
                    }
                }
                96..=97 => {
                    self.say(|| "key: Z".into());
                    self.player.step(false);
                }
                _ => {
                    let tracks = self.player.list.tracks();
                    if !tracks.is_empty() {
                        let path = tracks[self.rng.below(tracks.len())].clone();
                        self.player.tags.get_now(&path);
                        if self.player.shown.is_some() {
                            self.player.sift_in_place();
                        }
                    }
                }
            }
        }

        /// What the loop of the player does every time round, after the keys.
        fn round(&mut self, what: &str) {
            let before = self.player.deck.audio.review_peek();
            self.player.follow();
            if before.leaving && !self.player.deck.audio.review_peek().leaving {
                self.went += 1;
            }
            // The device does not wait for the loop: it may ask in the middle of a round.
            if self.rng.below(4) == 0 {
                self.decoders();
                self.device();
            }
            match self.player.deck.audio.failure() {
                Some(Failure::Device(_) | Failure::NotFound(_)) => unreachable!(),
                Some(Failure::NoSound) => {
                    let peek = self.player.deck.audio.review_peek();
                    let (path, _) = self.asked(peek.current).expect("something was asked for");
                    assert_eq!(
                        self.holds(peek.current),
                        Some(0),
                        "{what}: {path:?} has sound"
                    );
                    let loaded = self.player.deck.loaded.as_ref().map(|loaded| &loaded.path);
                    assert_eq!(Some(&path), loaded, "{what}: the wrong file is blamed");
                    self.say(|| format!("no sound in {path:?}"));
                    self.player.give_up_on_playing();
                }
                None if self.player.deck.audio.ended() => {
                    self.say(|| "ended".into());
                    self.player.go_on();
                }
                None => {}
            }
            self.check(what);
        }

        fn asked(&self, generation: u64) -> Option<(PathBuf, f64)> {
            self.player.deck.audio.review_asked(generation)
        }

        fn check(&self, what: &str) {
            let player = &self.player;
            let peek = player.deck.audio.review_peek();
            let loaded = player
                .deck
                .loaded
                .as_ref()
                .map(|loaded| loaded.path.clone());
            let marked = player.list.playing().and_then(|at| player.list.get(at));
            let state = format!(
                "{what}: loaded {loaded:?}, marked {marked:?}, {peek:?}, list {:?}",
                player.list.tracks()
            );
            assert_eq!(
                loaded.as_deref(),
                marked,
                "{state}: the mark is not on what is loaded"
            );
            let lined = match &player.deck.lined_up {
                LinedUp::File(next) => Some(next.path.clone()),
                _ => None,
            };
            assert!(!(peek.next.is_some() && peek.leaving), "{state}");
            assert_eq!(peek.leaving, peek.spent, "{state}");
            assert_eq!(
                lined.is_some(),
                peek.next.is_some() || peek.leaving,
                "{state}: the player and the engine differ on what is lined up ({lined:?})"
            );
            let sounding = self.asked(peek.current).map(|(path, _)| path);
            if peek.leaving {
                assert_eq!(sounding, lined, "{state}: gone over to another file");
            } else {
                assert_eq!(
                    sounding, loaded,
                    "{state}: one file shows and another sounds"
                );
                if let Some(next) = peek.next {
                    assert_eq!(self.asked(next).map(|(path, _)| path), lined, "{state}");
                }
            }
            if let Some(next) = &lined {
                // What is lined up is what comes next, once the loop has been round.
                let coming = player.coming().and_then(|at| player.list.get(at));
                assert!(
                    coming == Some(next.as_path()) || peek.leaving || peek.next.is_some(),
                    "{state}"
                );
            }
        }

        fn step(&mut self, what: &str) {
            self.decoders();
            self.device();
            let peek = self.player.deck.audio.review_peek();
            let lined = !matches!(self.player.deck.lined_up, LinedUp::Nothing);
            self.between += usize::from(peek.leaving);
            let keen = if peek.leaving {
                2
            } else if lined {
                3
            } else {
                5
            };
            let mut keys = 0;
            while self.rng.below(keen) == 0 && keys < 3 {
                self.key();
                keys += 1;
                if self.rng.below(4) == 0 {
                    self.decoders();
                    self.device();
                }
            }
            if peek.leaving {
                self.keys_between += keys;
            }
            self.round(what);
        }

        /// With no more keys pressed, the rest of what shows plays through in its order,
        /// each file once, and then the player stops.
        fn play_out(&mut self, what: &str) {
            if self.player.deck.paused {
                self.say(|| "key: space, to go on".into());
                self.player.toggle();
            }
            let playing = self.player.list.playing();
            let player = &self.player;
            let due: Vec<usize> = match playing {
                None => Vec::new(),
                Some(playing) => (playing + 1..player.list.len())
                    .filter(|&at| player.row_of(at).is_some())
                    .filter(|&at| {
                        let path = player.list.get(at).expect("in the list");
                        stated(&tags::stem(path)).is_some() && player.tags.bad(path).is_none()
                    })
                    .collect(),
            };
            REVIEW_MARKS.with(|marks| marks.borrow_mut().clear());
            // What is to sound from here on: the file that is playing if nothing of it has
            // yet, and then every file that is due and has sound in it, but for one that
            // the device has the first of already.
            let peek = self.player.deck.audio.review_peek();
            let mut to_sound: Vec<String> = Vec::new();
            if self.player.deck.loaded.is_some()
                && !self.sounded.contains(&peek.current)
                && self.holds(peek.current).is_some_and(|frames| frames > 0)
            {
                let (path, _) = self.asked(peek.current).expect("asked for");
                to_sound.push(tags::stem(&path).into_owned());
            }
            for (nth, &at) in due.iter().enumerate() {
                let path = self.player.list.get(at).expect("in the list");
                let name = tags::stem(path).into_owned();
                let has_begun = nth == 0 && peek.leaving && self.sounded.contains(&peek.current);
                if actual(&name) > 0 && !has_begun {
                    to_sound.push(name);
                }
            }
            let sounded_before = self.sounded.len();
            for _ in 0..20_000 {
                if self.player.deck.loaded.is_none() {
                    break;
                }
                self.decoders();
                self.device();
                self.round(what);
            }
            let names = |places: &[usize]| -> Vec<String> {
                let paths = places.iter().filter_map(|&at| self.player.list.get(at));
                paths.map(|path| tags::stem(path).into_owned()).collect()
            };
            let came: Vec<String> = REVIEW_MARKS.with(|marks| {
                let marks = marks.borrow();
                marks
                    .iter()
                    .map(|path| tags::stem(path).into_owned())
                    .collect()
            });
            assert!(
                self.player.deck.loaded.is_none(),
                "{what}: it never ends: {:?}, {:?} came of {:?}",
                self.player.deck.audio.review_peek(),
                came,
                names(&due),
            );
            assert_eq!(came, names(&due), "{what}: not what was to come");
            let sounded: Vec<String> = self.sounded[sounded_before..]
                .iter()
                .map(|&generation| {
                    let (path, _) = self.asked(generation).expect("asked for");
                    tags::stem(&path).into_owned()
                })
                .collect();
            assert_eq!(
                sounded, to_sound,
                "{what}: not what was to sound, each file once"
            );
            let peek = self.player.deck.audio.review_peek();
            assert!(!peek.leaving && peek.next.is_none(), "{what}: {peek:?}");
            assert!(
                matches!(self.player.deck.lined_up, LinedUp::Nothing),
                "{what}"
            );
        }
    }

    fn name(rng: &mut Rng, names: &mut usize) -> PathBuf {
        *names += 1;
        let kind = KINDS[rng.below(KINDS.len())];
        PathBuf::from(format!("/m/{kind}{names}.mp3"))
    }

    fn run(seed: u64, loud: bool) -> (usize, usize, usize) {
        let mut rig = Rig::new(seed, loud);
        let steps = 100 + rig.rng.below(400);
        rig.check(&format!("seed {seed} at the start"));
        for step in 0..steps {
            if loud {
                eprintln!("step {step}");
            }
            rig.step(&format!("seed {seed} step {step}"));
        }
        if loud {
            eprintln!("playing out");
        }
        rig.play_out(&format!("seed {seed} playing out"));
        (rig.between, rig.keys_between, rig.went)
    }

    /// 200 runs, which take a quarter of a minute. `REVIEW_SEEDS` sets how many there are
    /// and `REVIEW_FIRST` which is the first. With `REVIEW_LOUD=1` the first run is the only
    /// one, and each step of it is printed.
    #[test]
    #[ignore]
    fn review_what_shows_is_what_sounds_whatever_is_pressed() {
        let env = |name: &str, or: u64| {
            let set = std::env::var(name).ok();
            set.and_then(|n| n.parse().ok()).unwrap_or(or)
        };
        let (first, seeds) = (env("REVIEW_FIRST", 1), env("REVIEW_SEEDS", 200));
        if env("REVIEW_LOUD", 0) > 0 {
            run(first, true);
            return;
        }
        let mut totals = (0, 0, 0);
        for seed in first..first + seeds {
            let caught = std::panic::catch_unwind(|| run(seed, false));
            match caught {
                Ok((between, keys, went)) => {
                    totals = (totals.0 + between, totals.1 + keys, totals.2 + went);
                }
                Err(_) => panic!("seed {seed} failed: REVIEW_FIRST={seed} REVIEW_LOUD=1 shows it"),
            }
        }
        println!(
            "seeds {first}..{}: {} steps began between the sound going over and the player, \
             {} keys were pressed then, the player went over {} times",
            first + seeds,
            totals.0,
            totals.1,
            totals.2
        );
    }
}
