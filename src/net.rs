//! Music from the net: which addresses are known for what, and where the sound of a track
//! is to be had.
//!
//! A track on the net is named by its address, and that is what a playlist holds of it: the
//! address as text, in the place where a file has its path. The sound is not at that
//! address. For YouTube, `yt-dlp` is asked where it is, and names a stream that `ffmpeg`
//! reads as it reads a file. Asking takes seconds, so it is never done on the thread that
//! draws, and an answer is kept for as long as it holds good.
//!
//! An address of Spotify is known for what it is, and there is nothing yet that finds its
//! sound: see [`Address::trouble`].

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::NAME;
use crate::audio::{Find, Finder};
use crate::json::{self, Value};
use crate::media;

/// The program that is asked about an address of YouTube.
const TOOL: &str = "yt-dlp";

/// What `yt-dlp` is asked to pick of the streams of a track: the best there is of sound
/// alone. A stream that is live has none of those, and then it is a small picture with its
/// sound, of which only the sound is read.
const FORMAT: &str = "bestaudio/best[height<=480]/best";

/// What `yt-dlp` is asked to print of a track, as one line of JSON.
const TRACK: &str =
    "%(.{id,fulltitle,title,duration,is_live,live_status,channel,url,http_headers})j";

/// What `yt-dlp` is asked to print of each track of a playlist, as a line of JSON for
/// each, without asking the site about the track itself.
const LISTED: &str = "%(.{id,title,duration,ie_key,playlist_title})j";

/// How long `yt-dlp` is given to read a playlist through. It asks the site for a hundred
/// tracks at a time, and a playlist can hold thousands.
const LIST_LIMIT: Duration = Duration::from_secs(600);

/// What a playlist of YouTube calls a track that is in it and is not to be had.
const NOT_TO_BE_HAD: &[&str] = &["[Private video]", "[Deleted video]"];

/// How long `yt-dlp` waits for an answer from the net before it gives up on it, in seconds.
const SOCKET_WAIT: &str = "15";

/// How long `yt-dlp` is given to say where a track is, all in all. It asks the site
/// several things one after another, and each can take its time.
const ASK_LIMIT: Duration = Duration::from_secs(90);

/// The most addresses that are asked about at the same time. Each is a `yt-dlp` of its own,
/// and a site takes many askers at once for something other than a listener.
const ASKS_AT_ONCE: usize = 3;

/// How often one who waits for an answer looks whether it is still wanted.
const WAIT_STEP: Duration = Duration::from_millis(50);

/// How long before a stream runs out it is no longer begun on. A stream that is being read
/// goes on past that time, but it cannot be gone back to for more.
const MARGIN: Duration = Duration::from_secs(10 * 60);

/// How long a stream is taken to hold good when its address does not say, and the longest
/// that any is, whatever its address says.
const FRESH: Duration = Duration::from_secs(20 * 60);
const FRESH_AT_MOST: Duration = Duration::from_secs(6 * 60 * 60);

/// How long an address that could not be found is left alone by those who only ask ahead
/// of time. One who wants to play it asks at once.
const LEFT_ALONE: Duration = Duration::from_secs(60);

/// How long a connection over IPv6 is waited for before it is taken not to get through,
/// and how long one over IPv4 after that.
const V6_WAIT: Duration = Duration::from_millis(1000);
const V4_WAIT: Duration = Duration::from_secs(3);

/// How long it is left at that when it could not be told which way gets through, before
/// it is looked into again. It cannot be told when nothing gets through, and then looking
/// up the name of the site alone can take as long as the machine waits for an answer.
const LOOK_AGAIN: Duration = Duration::from_secs(30);

/// The name the C library knows its settings for looking up names by, in the environment.
const LOOKUP_SETTINGS: &str = "RES_OPTIONS";

/// How the name of a machine on the net is to be looked up, by this program and by the
/// ones it starts: a second is waited for the answer before it is asked for again, and it
/// is asked for three times. Left to itself the C library waits five seconds and asks
/// twice.
///
/// A question of that kind that gets lost on the way costs the whole wait, and every
/// program started here asks afresh: `yt-dlp` two or three names for a video, `ffmpeg`
/// one for its stream and one for its picture. On the machine this was written on, behind
/// a name server that left one question in eight unanswered, 90 names looked up one way
/// and the other took 1.01 s each as the library has it, with two not found at all, and
/// 0.19 s each this way, with all of them found. Eight starts of a video took 7.1 s each
/// and ten at worst as the library has it, and 5.9 s each and seven at worst this way.
const BRISK_LOOKUPS: &str = "timeout:1 attempts:3";

/// The settings to look names up by, if they are for this program to say: `None` where
/// whoever started it has said how they want it, in `theirs`.
fn lookup_settings(theirs: Option<&OsStr>) -> Option<&'static str> {
    theirs.is_none().then_some(BRISK_LOOKUPS)
}

/// Have names on the net looked up briskly, by this program and by the ones it starts,
/// unless the environment says already how they are to be looked up. The C library takes
/// its settings from the environment, and a program that is started is handed the
/// environment of the one that starts it.
///
/// This has to be the first thing the program does. The environment is not to be changed
/// while another thread may be reading it, and at that point there is no other.
pub fn look_names_up_briskly() {
    if let Some(settings) = lookup_settings(env::var_os(LOOKUP_SETTINGS).as_deref()) {
        // SAFETY: `main` calls this before it does anything else, so no other thread
        // exists that could be reading the environment.
        unsafe { env::set_var(LOOKUP_SETTINGS, settings) };
    }
}

/// What is said of a track when the site could not be asked about it at all: the net is
/// down, or the machine is not on it. That is nothing against the track, which is as it
/// was, and it is tried again whenever its turn comes.
pub const UNREACHED: &str = "the net cannot be reached";

/// What is said to one who asked for a stream and no longer waits for it.
const NOT_WANTED: &str = "nobody waits for it any more";

/// How long a track that is to play is left before the site is asked about it. A key that
/// is held goes through a row of tracks in a moment, and only the one it stops on is worth
/// asking about.
const SETTLE: Duration = Duration::from_millis(250);

/// A site that music is known to be at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Site {
    YouTube,
    Spotify,
}

/// What an address leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Something to play: a video, a song.
    Track,
    /// Tracks, one after another: a playlist, an album.
    List,
}

/// An address on the net of something to play, at a site that is known.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Address {
    pub site: Site,
    pub kind: Kind,
    /// What the site itself knows it by.
    id: String,
    /// The address written the one way this program writes it, whichever of the many ways
    /// it was typed: with no word of where in it to start, or of who passed it on.
    text: String,
}

impl Address {
    fn new(site: Site, kind: Kind, id: &str, text: String) -> Self {
        Self {
            site,
            kind,
            id: id.to_string(),
            text,
        }
    }

    /// The address as it is kept, shown and handed on.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The address as a playlist holds it: in the place of the path of a file.
    pub fn as_path(&self) -> PathBuf {
        PathBuf::from(&self.text)
    }

    /// The address without the part that every address has, to show while its title is not
    /// known yet.
    pub fn short(&self) -> &str {
        let text = self.text.strip_prefix("https://").unwrap_or(&self.text);
        text.strip_prefix("www.").unwrap_or(text)
    }

    /// Why nothing can be played from this address, if nothing can. An address of Spotify
    /// is read and told for what it is, and that is as far as it goes: what finds its
    /// sound is still to be written.
    pub fn trouble(&self) -> Option<String> {
        match self.site {
            Site::Spotify => Some(format!("{NAME} does not play from Spotify yet")),
            Site::YouTube => None,
        }
    }

    /// The address of a small picture of the track, if the site has one for the asking:
    /// what stands for it in a list of videos.
    pub fn picture(&self) -> Option<String> {
        match (self.site, self.kind) {
            // Of the sizes YouTube keeps, this is the one that every video has and that
            // has no black bars above and below.
            (Site::YouTube, Kind::Track) => {
                Some(format!("https://i.ytimg.com/vi/{}/mqdefault.jpg", self.id))
            }
            _ => None,
        }
    }
}

/// Whether the place of a track in a playlist holds an address and no path. A path in a
/// playlist is whole, and starts at the root.
pub fn is_address(place: &Path) -> bool {
    let place = place.as_os_str().as_encoded_bytes();
    place.starts_with(b"https://") || place.starts_with(b"http://")
}

/// The address that the place of a track in a playlist holds, if it holds one.
pub fn address_of(place: &Path) -> Option<Address> {
    if !is_address(place) {
        return None;
    }
    address(place.to_str()?)?.ok()
}

/// Read `text` as an address on the net. `None` if it is none: then it is the name of a
/// file, or an address of some kind that has nothing to do with the net. An address of
/// the net that names nothing this program plays from comes back as the reason why not.
///
/// An address of a known site is taken without `https://` before it too, as it is often
/// typed.
pub fn address(text: &str) -> Option<Result<Address, String>> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("spotify:") {
        return Some(spotify(rest.split(':')));
    }
    let after = |kind: &str| {
        let start = text.get(..kind.len())?;
        start
            .eq_ignore_ascii_case(kind)
            .then(|| &text[kind.len()..])
    };
    let (rest, said) = match after("https://").or_else(|| after("http://")) {
        Some(rest) => (rest, true),
        None => (text, false),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (machine, rest) = rest.split_at(end);
    // What comes before an `@` is a name to give the machine, and no part of its own.
    let machine = machine.rsplit('@').next().unwrap_or(machine);
    let machine = machine.split(':').next().unwrap_or(machine);
    let machine = machine.trim_end_matches('.').to_ascii_lowercase();
    let at = |site: &str| machine == site || machine.ends_with(&format!(".{site}"));
    let rest = rest.split('#').next().unwrap_or(rest);
    let (path, asked) = rest.split_once('?').unwrap_or((rest, ""));
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if at("youtube.com") || at("youtube-nocookie.com") {
        Some(youtube(&parts, asked))
    } else if at("youtu.be") {
        // The short way of writing it: the video is all there is after the machine.
        let video = parts.first().copied();
        Some(youtube(
            &["watch"],
            &format!("v={}&{asked}", video.unwrap_or("")),
        ))
    } else if at("spotify.com") {
        Some(spotify(parts.into_iter()))
    } else if at("spotify.link") {
        Some(Err(
            "a short link of Spotify does not say what it leads to".into()
        ))
    } else if said {
        Some(Err(format!(
            "{NAME} plays from YouTube, and from nowhere else on the net"
        )))
    } else {
        None
    }
}

/// Whether `id` can be what YouTube knows a video by: eleven of its letters.
fn is_video(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(is_id_letter)
}

/// Whether `id` can be what YouTube knows a playlist by.
fn is_list(id: &str) -> bool {
    (2..=64).contains(&id.len()) && id.bytes().all(is_id_letter)
}

fn is_id_letter(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

/// The address of YouTube that has `parts` between the slashes after the machine, and
/// `asked` after the question mark.
fn youtube(parts: &[&str], asked: &str) -> Result<Address, String> {
    let said = |name: &str| {
        asked.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == name).then_some(value)
        })
    };
    let video = match parts {
        // An address for showing a playlist in another page has this word where the
        // video goes, and it is as long as a video's name.
        ["embed", "videoseries", ..] => None,
        ["watch"] | [] => said("v"),
        ["watch" | "shorts" | "live" | "embed" | "v" | "e", id, ..] => Some(*id),
        _ => None,
    };
    // An address that names a video and the playlist it was found in is the video: that
    // is what whoever copied it was looking at. The lists that YouTube makes up around a
    // video go on for hundreds of others.
    if let Some(id) = video {
        if !is_video(id) {
            return Err("that is not what YouTube calls a video".into());
        }
        let text = format!("https://www.youtube.com/watch?v={id}");
        return Ok(Address::new(Site::YouTube, Kind::Track, id, text));
    }
    let listing = matches!(
        parts,
        ["playlist"] | ["watch"] | ["embed", "videoseries"] | []
    );
    match said("list") {
        Some(id) if listing && is_list(id) => {
            let text = format!("https://www.youtube.com/playlist?list={id}");
            Ok(Address::new(Site::YouTube, Kind::List, id, text))
        }
        Some(_) if listing => Err("that is not what YouTube calls a playlist".into()),
        _ => Err("it names neither a video nor a playlist of YouTube".into()),
    }
}

/// The address of Spotify that says `words`, one after another, of what it leads to: the
/// kind of thing and then what Spotify knows it by. Between colons, as `spotify:track:…`,
/// or between slashes, as a page of `open.spotify.com`.
fn spotify<'a>(words: impl Iterator<Item = &'a str>) -> Result<Address, String> {
    let nothing = || "it names nothing of Spotify that could be played".to_string();
    let mut words = words.peekable();
    // What may come before the kind of thing: the language of the page, a page made for
    // showing in another, and whose playlist it is, as it used to be written.
    loop {
        match words.peek() {
            Some(word) if word.starts_with("intl-") || *word == "embed" => {
                words.next();
            }
            Some(&"user") => {
                words.next();
                words.next();
            }
            _ => break,
        }
    }
    let (what, id) = words.next().zip(words.next()).ok_or_else(nothing)?;
    let kind = match what {
        "track" | "episode" => Kind::Track,
        "album" | "playlist" | "show" | "artist" => Kind::List,
        _ => return Err(nothing()),
    };
    // Twenty-two letters and digits.
    if id.len() != 22 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err(nothing());
    }
    let text = format!("https://open.spotify.com/{what}/{id}");
    Ok(Address::new(Site::Spotify, kind, id, text))
}

/// What is said where `yt-dlp` is not there to be asked.
fn no_tool() -> String {
    format!("{TOOL} is not installed, and it is what finds the sound of YouTube")
}

/// Why nothing of YouTube can be played on this machine, if nothing can: `yt-dlp` is
/// nowhere the shell would find it. This is looked into once.
pub fn tool_trouble() -> Option<String> {
    static MISSING: OnceLock<bool> = OnceLock::new();
    let missing = *MISSING.get_or_init(|| {
        let folders = env::var_os("PATH").unwrap_or_default();
        !tool_is_among(&folders)
    });
    missing.then(no_tool)
}

/// Whether `yt-dlp` is in one of `folders`, written as the shell has them, as a file
/// that may be run.
fn tool_is_among(folders: &OsStr) -> bool {
    env::split_paths(folders).any(|folder| {
        let tool = folder.join(TOOL);
        let runs = |found: fs::Metadata| found.is_file() && found.permissions().mode() & 0o111 != 0;
        tool.metadata().is_ok_and(runs)
    })
}

/// What is known of a track on the net without any of its sound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub title: Option<String>,
    /// Its length in seconds. A stream that is live has none.
    pub duration: Option<f64>,
    /// It is being sent as it happens: it has no end yet, and no other place to go to in
    /// it than where it is now.
    pub live: bool,
}

/// Where the sound of a track is to be had for a while: an address that `ffmpeg` reads,
/// and what to say when asking for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stream {
    pub url: String,
    /// Names and what goes with them, as a browser would send them along.
    pub headers: Vec<(String, String)>,
}

impl Stream {
    /// The stream as something for `ffmpeg` to read.
    pub fn input(&self) -> Option<media::Input> {
        media::Input::stream(&self.url, &self.headers)
    }
}

/// A track of a playlist on the net, as the playlist names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub address: Address,
    /// What the playlist calls it, and how long it says it is, in seconds.
    pub title: Option<String>,
    pub duration: Option<f64>,
}

/// What reading a playlist on the net came to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListRead {
    /// What the playlist is called.
    pub title: Option<String>,
    /// How many tracks it handed over.
    pub tracks: usize,
    /// How many it names that are not to be had: private ones, ones that were taken
    /// down, and what is no video at all.
    pub left_out: usize,
}

/// Runs `yt-dlp` with these arguments, for no longer than the time given, and hands on
/// each line it prints. An `Err` holds why it failed, in a few words. Tests put something
/// in its place that needs no net.
pub(crate) type Ask =
    dyn Fn(&[String], Duration, &mut dyn FnMut(&str)) -> Result<(), String> + Send + Sync;

/// Finds out whether only IPv4 gets through to the site. `None` when that cannot be told.
type Reach = dyn Fn() -> Option<bool> + Send + Sync;

#[derive(Default)]
struct Known {
    facts: HashMap<String, Facts>,
    /// The stream of each track that has been asked about, and until when it holds good.
    streams: HashMap<String, (Stream, Instant)>,
    /// The addresses that are being asked about right now.
    asking: HashSet<String>,
    /// The addresses that somebody has set out to ask about ahead of time, and has not
    /// had an answer for yet.
    ahead: HashSet<String>,
    /// When an address was last asked about in vain, and what the answer was.
    failed: HashMap<String, (Instant, String)>,
}

/// What has been found out about the tracks on the net, and the way to find out more.
pub struct Net {
    known: Mutex<Known>,
    /// Signalled when an answer has come in, good or bad.
    news: Condvar,
    ask: Box<Ask>,
    reach: Box<Reach>,
    /// Whether `yt-dlp` is told to keep to IPv4, with when that was last looked into.
    /// `None` until it has been found out.
    v4_only: Mutex<(Option<bool>, Option<Instant>)>,
    /// Why nothing can be asked, if nothing can: it is `yt-dlp` that is asked, and it is
    /// not there.
    missing: Option<String>,
}

impl Net {
    /// A net that asks `yt-dlp`.
    pub fn new() -> Self {
        let ask = |arguments: &[String], limit: Duration, each: &mut dyn FnMut(&str)| {
            run(TOOL, arguments, limit, each)
        };
        let mut net = Self::asking_with(Box::new(ask), Box::new(only_v4_gets_through));
        net.missing = tool_trouble();
        net
    }

    /// A net that asks with `ask`, and finds out which way gets through with `reach`.
    pub(crate) fn asking_with(ask: Box<Ask>, reach: Box<Reach>) -> Self {
        Self {
            known: Mutex::default(),
            news: Condvar::new(),
            ask,
            reach,
            v4_only: Mutex::new((None, None)),
            missing: None,
        }
    }

    /// Why nothing can be asked of this net, if nothing can: the program that does the
    /// asking is not there.
    pub fn trouble(&self) -> Option<String> {
        self.missing.clone()
    }

    /// Read the playlist at `address`, and hand each of its tracks to `each` as the site
    /// hands them over, a hundred or so at a time. The tracks themselves are not asked
    /// about: what the playlist says of each is all that is known of it. This takes as long
    /// as the playlist is long.
    pub fn list(
        &self,
        address: &Address,
        each: &mut dyn FnMut(Listed),
    ) -> Result<ListRead, String> {
        let mut arguments = self.arguments();
        arguments.extend(
            ["--yes-playlist", "--flat-playlist", "--print", LISTED, "--"].map(String::from),
        );
        arguments.push(address.text().to_string());
        let mut read = ListRead::default();
        (self.ask)(&arguments, LIST_LIMIT, &mut |line| {
            let Some(entry @ Value::Map(_)) = json::parse(line) else {
                return;
            };
            if read.title.is_none() {
                read.title = entry.text("playlist_title").map(str::to_string);
            }
            match listed_in(&entry) {
                Some(listed) => {
                    read.tracks += 1;
                    each(listed);
                }
                None => read.left_out += 1,
            }
        })?;
        Ok(read)
    }

    /// One who asks and falls over leaves nothing half-done here, so the others go on.
    fn lock(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What is known of the track at `address` so far, without asking.
    pub fn peek(&self, address: &Address) -> Option<Facts> {
        self.lock().facts.get(address.text()).cloned()
    }

    /// Whether the stream of the track at `address` is at hand, and good for a while yet.
    pub fn ready(&self, address: &Address) -> bool {
        fresh(&self.lock(), address.text()).is_some()
    }

    /// What the track at `address` is called and how long it is. This asks the site unless
    /// it is known already, and that takes seconds.
    pub fn facts(&self, address: &Address) -> Result<Facts, String> {
        let known = |known: &Known| known.facts.get(address.text()).cloned();
        self.find(address, &|| true, &known)
    }

    /// Where the sound of the track at `address` is to be had. This asks the site unless a
    /// stream is at hand that is good for a while yet. `wanted` tells whether whoever
    /// asked still waits: one who does not is told so, and nothing more is done for them.
    pub fn stream(&self, address: &Address, wanted: &dyn Fn() -> bool) -> Result<Stream, String> {
        self.find(address, wanted, &|known| fresh(known, address.text()))
    }

    /// See to it that the stream of the track at `address` is at hand before long, without
    /// waiting for it: the track comes next. This is said every time round the player's
    /// loop, and nearly always there is nothing to do.
    pub fn warm(self: &Arc<Self>, address: &Address) {
        {
            let mut known = self.lock();
            let key = address.text();
            let left_alone = known
                .failed
                .get(key)
                .is_some_and(|(when, _)| when.elapsed() < LEFT_ALONE);
            if left_alone || known.asking.contains(key) || fresh(&known, key).is_some() {
                return;
            }
            // Noted here and now: the one who goes to ask takes a moment to get going, and
            // this is said again before that moment is over.
            if !known.ahead.insert(key.to_string()) {
                return;
            }
        }
        let (net, address) = (Arc::clone(self), address.clone());
        thread::spawn(move || {
            let _ = net.stream(&address, &|| true);
            net.lock().ahead.remove(address.text());
        });
    }

    /// Forget the stream of the track at `address`: it turned out not to give any sound,
    /// whatever time it had left. What the track is called is kept.
    pub fn spoil(&self, address: &Address) {
        self.lock().streams.remove(address.text());
    }

    /// Forget all that is known of the track at `address`, so that the site is asked what
    /// it is as well as where its sound is: something that was being sent as it happened
    /// may not be any more.
    pub fn forget(&self, address: &Address) {
        let mut known = self.lock();
        known.streams.remove(address.text());
        known.facts.remove(address.text());
    }

    /// Get `have` of what is known, asking about `address` first if it is not there. Only
    /// one asks about an address at a time: whoever else wants the same waits for that
    /// answer, and takes it.
    fn find<T>(
        &self,
        address: &Address,
        wanted: &dyn Fn() -> bool,
        have: &dyn Fn(&Known) -> Option<T>,
    ) -> Result<T, String> {
        let key = address.text();
        let since = Instant::now();
        let mut known = self.lock();
        loop {
            if let Some(had) = have(&known) {
                return Ok(had);
            }
            // Somebody else asked meanwhile, and was told no.
            if let Some((when, reason)) = known.failed.get(key)
                && *when >= since
            {
                return Err(reason.clone());
            }
            if !wanted() {
                return Err(NOT_WANTED.into());
            }
            if !known.asking.contains(key) && known.asking.len() < ASKS_AT_ONCE {
                break;
            }
            let waited = self.news.wait_timeout(known, WAIT_STEP);
            known = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        known.asking.insert(key.to_string());
        drop(known);
        // If the asking falls over, this address is no longer being asked about all the same.
        let asking = Asking { net: self, key };
        let found = self.ask_about(address);
        let mut known = self.lock();
        // The asking is over and its answer is in what is known, both at once: one who
        // waits for the answer must not see the one without the other, or they would ask
        // again.
        known.asking.remove(key);
        std::mem::forget(asking);
        let answer = match found {
            Ok((facts, stream, good_for)) => {
                known.failed.remove(key);
                known.facts.insert(key.to_string(), facts);
                let until = Instant::now() + good_for;
                known.streams.insert(key.to_string(), (stream, until));
                // A stream with no time left as it comes in is good for nothing, and to
                // wait for another would be to ask for the same again.
                have(&known).ok_or_else(|| "its stream ran out as it was found".to_string())
            }
            Err(reason) => {
                let failed = (Instant::now(), reason.clone());
                known.failed.insert(key.to_string(), failed);
                Err(reason)
            }
        };
        drop(known);
        self.news.notify_all();
        answer
    }

    /// Ask `yt-dlp` about the track at `address`: what it is, where its sound is, and for
    /// how long that holds good.
    fn ask_about(&self, address: &Address) -> Result<(Facts, Stream, Duration), String> {
        let mut arguments = self.arguments();
        // The video alone, though its address may name a playlist too, and all of what
        // there is to know of it, whatever a setting of the user's own says of playlists.
        let track = ["--no-playlist", "--no-flat-playlist", "-f", FORMAT];
        arguments.extend(track.map(String::from));
        arguments.extend(["--print", TRACK, "--"].map(String::from));
        arguments.push(address.text().to_string());
        let mut answer = None;
        (self.ask)(&arguments, ASK_LIMIT, &mut |line| {
            // A setting of the user's own can have yt-dlp print other lines as well.
            if answer.is_none()
                && let Some(value @ Value::Map(_)) = json::parse(line)
            {
                answer = Some(value);
            }
        })?;
        let answer = answer.ok_or_else(|| format!("{TOOL} had nothing to say of it"))?;
        let stream =
            stream_in(&answer).ok_or_else(|| format!("{TOOL} named no stream that can be read"))?;
        let good_for = good_for(&stream.url, SystemTime::now());
        Ok((facts_in(&answer), stream, good_for))
    }

    /// What `yt-dlp` is told every time, whatever it is asked.
    fn arguments(&self) -> Vec<String> {
        // Nothing is to be fetched but the answer: `--print` says so by itself, unless a
        // setting of the user's own says that everything printed is fetched as well.
        let always = [
            "--simulate",
            "--no-warnings",
            "--socket-timeout",
            SOCKET_WAIT,
        ];
        let mut arguments: Vec<String> = always.map(String::from).into();
        if self.keep_to_v4() {
            arguments.push("--force-ipv4".into());
        }
        arguments
    }

    /// Whether `yt-dlp` is to keep to IPv4. On a machine that has an address of IPv6 and
    /// no way out for it, every connection is tried that way first and waited for until
    /// it is given up, and `yt-dlp` makes a handful of them for one track: that is fifteen
    /// seconds and more, where four would do. Where IPv6 gets through, nothing is said, and
    /// it is used.
    fn keep_to_v4(&self) -> bool {
        // The lock is held while this is found out: whoever else asks waits for the one
        // answer.
        let mut known = self.v4_only.lock().unwrap_or_else(PoisonError::into_inner);
        let (keep, looked) = *known;
        let lately = looked.is_some_and(|looked| looked.elapsed() < LOOK_AGAIN);
        if keep.is_none() && !lately {
            *known = ((self.reach)(), Some(Instant::now()));
        }
        known.0.unwrap_or(false)
    }
}

/// An address that is being asked about, for as long as this value lasts.
struct Asking<'a> {
    net: &'a Net,
    key: &'a str,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.net.lock().asking.remove(self.key);
        self.net.news.notify_all();
    }
}

/// The stream that is at hand for the track at `key`, if it is good for a while yet.
fn fresh(known: &Known, key: &str) -> Option<Stream> {
    let (stream, until) = known.streams.get(key)?;
    (Instant::now() < *until).then(|| stream.clone())
}

/// What `answer`, a line of `yt-dlp`, says of what a track is.
fn facts_in(answer: &Value) -> Facts {
    // The title of a stream that is live has the time of asking after it, and this one
    // has not.
    let title = answer.text("fulltitle").or_else(|| answer.text("title"));
    let title = title.map(str::trim).filter(|title| !title.is_empty());
    // A channel that YouTube made for the music of an artist is called after them, and
    // what is in it is called after the song alone.
    let artist = answer
        .text("channel")
        .and_then(|channel| channel.strip_suffix(" - Topic"));
    let title = match (artist, title) {
        (Some(artist), Some(title)) if !title.to_lowercase().contains(&artist.to_lowercase()) => {
            Some(format!("{artist} - {title}"))
        }
        (_, title) => title.map(str::to_string),
    };
    let live = answer.is_true("is_live") || answer.text("live_status") == Some("is_live");
    Facts {
        title,
        duration: answer
            .number("duration")
            .filter(|duration| *duration > 0.0 && !live),
        live,
    }
}

/// The track that `entry`, a line of `yt-dlp` about one thing in a playlist, names. `None`
/// if it is no video of YouTube, or one that is not to be had.
fn listed_in(entry: &Value) -> Option<Listed> {
    let id = entry.text("id").filter(|id| is_video(id))?;
    // Where it says what kind of thing this is, it has to say that it is a video: a list
    // of YouTube can hold other lists.
    if entry.text("ie_key").is_some_and(|kind| kind != "Youtube") {
        return None;
    }
    let title = entry.text("title").map(str::trim);
    if title.is_some_and(|title| NOT_TO_BE_HAD.contains(&title)) {
        return None;
    }
    let text = format!("https://www.youtube.com/watch?v={id}");
    Some(Listed {
        address: Address::new(Site::YouTube, Kind::Track, id, text),
        title: title.filter(|title| !title.is_empty()).map(str::to_string),
        duration: entry.number("duration").filter(|duration| *duration > 0.0),
    })
}

/// The stream that `answer`, a line of `yt-dlp`, names. `None` if it names none, or
/// something that is no address of the net: this goes to `ffmpeg`, which reads much else
/// when it is handed it.
fn stream_in(answer: &Value) -> Option<Stream> {
    let url = answer.text("url")?;
    let headers = answer
        .texts("http_headers")
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect::<Vec<_>>();
    // Whether it will do is for the one to say that hands it to ffmpeg.
    media::Input::stream(url, &headers)?;
    Some(Stream {
        url: url.to_string(),
        headers,
    })
}

/// How long the stream at `url` can still be begun on, as of `now`. A stream of YouTube
/// says in its address when it runs out, as seconds since 1970.
fn good_for(url: &str, now: SystemTime) -> Duration {
    let runs_out = ["expire=", "/expire/"].iter().find_map(|mark| {
        let after = &url[url.find(mark)? + mark.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        after[..digits].parse::<u64>().ok()
    });
    let now = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    match runs_out {
        Some(at) => Duration::from_secs(at.saturating_sub(now))
            .saturating_sub(MARGIN)
            .min(FRESH_AT_MOST),
        None => FRESH,
    }
}

/// Why `yt-dlp` failed, out of what it printed while it did: the last of its errors,
/// without the marks it puts before one, and no more than its first sentence.
fn why_failed(printed: &str) -> String {
    let lines = || printed.lines().rev().map(str::trim);
    let said = lines().find_map(|line| line.strip_prefix("ERROR:"));
    // With no error among its lines, the last line is all there is to go by, as it is.
    let Some(error) = said.or_else(|| lines().find(|line| !line.is_empty())) else {
        return format!("{TOOL} failed, and did not say why");
    };
    let unreached = [
        "failed to resolve",
        "name resolution",
        "network is unreachable",
        "no route to host",
        "timed out",
        "connection refused",
        "connection reset",
    ];
    let small = error.to_lowercase();
    if unreached.iter().any(|sign| small.contains(sign)) {
        return UNREACHED.into();
    }
    // `[youtube] jNQXAC9IVRw: This video is unavailable`: who says it, and of what.
    let mut error = error.trim();
    if error.starts_with('[')
        && let Some((_, rest)) = error.split_once("] ")
    {
        error = rest;
        if let Some((of, rest)) = error.split_once(": ")
            && !of.contains(char::is_whitespace)
        {
            error = rest;
        }
    }
    let error = error.split(" (caused by ").next().unwrap_or(error);
    let error = error.split(". ").next().unwrap_or(error);
    let error = error.trim().trim_end_matches('.');
    // This goes on in mid-sentence, after the name of the track. A word that is all
    // capitals, or a name, keeps its capital.
    let mut letters = error.chars();
    let named = said.is_none() || error.starts_with("YouTube");
    match (letters.next(), letters.next()) {
        (Some(first), Some(second)) if second.is_lowercase() && !named => first
            .to_lowercase()
            .chain([second])
            .chain(letters)
            .collect(),
        _ if error.is_empty() => format!("{TOOL} failed, and did not say why"),
        _ => error.to_string(),
    }
}

/// What finds the stream of a track on the net for the sound engine, by asking `net`. A
/// file on disk needs none found.
pub fn finder(net: &Arc<Net>) -> Finder {
    let net = Arc::clone(net);
    Arc::new(move |place: &Path| {
        if !is_address(place) {
            return None;
        }
        let (net, address) = (Arc::clone(&net), address_of(place));
        let find = move |wanted: &dyn Fn() -> bool| {
            let address =
                address.ok_or_else(|| "it is no address of anything to play".to_string())?;
            let since = Instant::now();
            while !net.ready(&address) && since.elapsed() < SETTLE {
                if !wanted() {
                    return Err(NOT_WANTED.to_string());
                }
                thread::sleep(WAIT_STEP);
            }
            let stream = net.stream(&address, wanted)?;
            stream
                .input()
                .ok_or_else(|| format!("{TOOL} named no stream that can be read"))
        };
        Some(Box::new(find) as Find)
    })
}

/// Run `program` with `arguments` for no longer than `limit`, and hand each line it prints
/// to `each`. It is `yt-dlp` that is run, and what is said when this fails is said of that.
fn run(
    program: &str,
    arguments: &[String],
    limit: Duration,
    each: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // A group of its own, so that it can be ended together with whatever it starts:
        // one of those left behind would hold its output open, and keep the reader of
        // it waiting.
        .process_group(0);
    media::die_with_parent(&mut command);
    let mut child = command.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => no_tool(),
        _ => format!("{TOOL} could not be run ({e})"),
    })?;
    let lines = child.stdout.take().expect("stdout was piped");
    let mut errors = child.stderr.take().expect("stderr was piped");
    // What it has against the address is read on a thread of its own: a program that is
    // not listened to on one side stops writing on the other.
    let complaints = thread::spawn(move || {
        let mut printed = String::new();
        let _ = errors.read_to_string(&mut printed);
        printed
    });
    // One that takes too long is ended, and whoever reads its lines sees the end of them.
    let (done, overdue) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let watch = {
        let (done, overdue, id) = (Arc::clone(&done), Arc::clone(&overdue), child.id());
        let until = Instant::now() + limit;
        thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                if Instant::now() >= until {
                    overdue.store(true, Ordering::SeqCst);
                    // SAFETY: the process is a child of this one that has not been waited
                    // for, so its number is still its own, and that of its group.
                    unsafe { libc::kill(-(id as libc::pid_t), libc::SIGKILL) };
                    return;
                }
                thread::sleep(WAIT_STEP);
            }
        })
    };
    for line in BufReader::new(lines).lines() {
        match line {
            Ok(line) => each(&line),
            Err(_) => break,
        }
    }
    // The watch is told only once the program has ended: until then its number is its own.
    let status = child.wait();
    done.store(true, Ordering::SeqCst);
    let _ = watch.join();
    let printed = complaints.join().unwrap_or_default();
    if overdue.load(Ordering::SeqCst) {
        return Err(format!("{TOOL} took too long to answer"));
    }
    match status {
        Ok(status) if status.success() => Ok(()),
        _ => Err(why_failed(&printed)),
    }
}

/// Whether only IPv4 gets through to YouTube from this machine. `None` if nothing does, or
/// the name cannot be looked up: then it is not known, and is found out the next time.
fn only_v4_gets_through() -> Option<bool> {
    // With nothing there to be told which way to go, there is nothing to find out, and one
    // who is to hear that it is not there need not wait for this first.
    if tool_trouble().is_some() {
        return None;
    }
    let found: Vec<SocketAddr> = ("www.youtube.com", 443).to_socket_addrs().ok()?.collect();
    let v6 = found.iter().find(|address| address.is_ipv6());
    let v4 = found.iter().find(|address| address.is_ipv4());
    match (v6, v4) {
        (Some(v6), Some(v4)) => {
            if TcpStream::connect_timeout(v6, V6_WAIT).is_ok() {
                Some(false)
            } else {
                TcpStream::connect_timeout(v4, V4_WAIT).ok().map(|_| true)
            }
        }
        // With one way only there is nothing to choose between.
        _ => Some(false),
    }
}

/// Nets for tests, which ask nobody.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A net that has no answer to give: whatever is asked of it could not be found.
    pub fn unasked() -> Net {
        answering(|_| Err("ERROR: nothing is to be asked in this test".into()))
    }

    /// A net on a machine that has no `yt-dlp`.
    pub fn with_nobody_to_ask() -> Net {
        let mut net = unasked();
        net.missing = Some(no_tool());
        net
    }

    /// A net that answers with what `answer` gives for the address asked about: a line as
    /// `yt-dlp` prints it, or what `yt-dlp` prints when it fails.
    pub fn answering(
        answer: impl Fn(&str) -> Result<String, String> + Send + Sync + 'static,
    ) -> Net {
        let ask = move |arguments: &[String], _: Duration, each: &mut dyn FnMut(&str)| {
            let address = arguments.last().expect("an address is asked about");
            match answer(address) {
                Ok(line) => {
                    each(&line);
                    Ok(())
                }
                Err(printed) => Err(why_failed(&printed)),
            }
        };
        Net::asking_with(Box::new(ask), Box::new(|| Some(false)))
    }

    /// A net that answers with what `answer` gives for the address asked about, where
    /// that is a playlist: the lines `yt-dlp` prints of what is in it.
    pub fn listing(
        answer: impl Fn(&str) -> Result<Vec<String>, String> + Send + Sync + 'static,
    ) -> Net {
        let ask = move |arguments: &[String], _: Duration, each: &mut dyn FnMut(&str)| {
            let address = arguments.last().expect("an address is asked about");
            match answer(address) {
                Ok(lines) => {
                    lines.iter().for_each(|line| each(line));
                    Ok(())
                }
                Err(printed) => Err(why_failed(&printed)),
            }
        };
        Net::asking_with(Box::new(ask), Box::new(|| Some(false)))
    }

    /// The line `yt-dlp` prints of a video in a playlist: what the site knows it by,
    /// what it is called, and how many seconds long it is.
    pub fn listed(id: &str, title: &str, seconds: u32) -> String {
        format!(
            r#"{{"id": "{id}", "title": "{title}", "duration": {seconds}, "ie_key": "Youtube", "playlist_title": "A list of the test"}}"#
        )
    }

    /// The line `yt-dlp` prints of a track with this title that is this many seconds
    /// long. Its stream holds good for six hours from now.
    pub fn track(title: &str, seconds: u32) -> String {
        track_until(title, seconds, 6 * 60 * 60)
    }

    /// The same, with a stream that runs out this many seconds from now.
    pub fn track_until(title: &str, seconds: u32, runs_out_in: i64) -> String {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let runs_out = now.as_secs() as i64 + runs_out_in;
        format!(
            r#"{{"id": "jNQXAC9IVRw", "fulltitle": "{title}", "title": "{title}",
            "duration": {seconds}, "is_live": false, "live_status": "not_live",
            "channel": "someone",
            "url": "https://rr2---sn.googlevideo.example/videoplayback?expire={runs_out}&id=1",
            "http_headers": {{"User-Agent": "Mozilla/5.0 (test)", "Accept": "*/*"}}}}"#
        )
        .replace('\n', " ")
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{answering, listed, listing, track, track_until, unasked};
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    fn zoo() -> Address {
        address("https://www.youtube.com/watch?v=jNQXAC9IVRw")
            .expect("an address")
            .expect("of a video")
    }

    fn other(id: &str) -> Address {
        address(&format!("https://www.youtube.com/watch?v={id}"))
            .expect("an address")
            .expect("of a video")
    }

    #[test]
    fn a_video_of_youtube_is_known_however_its_address_is_written() {
        let video = "https://www.youtube.com/watch?v=jNQXAC9IVRw";
        for written in [
            "https://www.youtube.com/watch?v=jNQXAC9IVRw",
            "http://www.youtube.com/watch?v=jNQXAC9IVRw",
            "HTTPS://WWW.YouTube.com/watch?v=jNQXAC9IVRw",
            "https://youtube.com/watch?v=jNQXAC9IVRw",
            "https://m.youtube.com/watch?v=jNQXAC9IVRw",
            "https://music.youtube.com/watch?v=jNQXAC9IVRw&feature=share",
            "https://www.youtube.com/watch?v=jNQXAC9IVRw&t=42s",
            "https://www.youtube.com/watch?feature=shared&v=jNQXAC9IVRw",
            "https://www.youtube.com/watch?v=jNQXAC9IVRw#t=10",
            "https://www.youtube.com:443/watch?v=jNQXAC9IVRw",
            "https://www.youtube.com./watch?v=jNQXAC9IVRw",
            "https://youtu.be/jNQXAC9IVRw",
            "https://youtu.be/jNQXAC9IVRw?si=AbCdEfGhIjKlMnOp&t=5",
            "https://www.youtube.com/shorts/jNQXAC9IVRw",
            "https://www.youtube.com/live/jNQXAC9IVRw?feature=share",
            "https://www.youtube.com/embed/jNQXAC9IVRw",
            "https://www.youtube-nocookie.com/embed/jNQXAC9IVRw?rel=0",
            "https://www.youtube.com/v/jNQXAC9IVRw",
            "https://www.youtube.com/watch/jNQXAC9IVRw",
            // As it is typed by hand, with nothing before the machine.
            "youtube.com/watch?v=jNQXAC9IVRw",
            "www.youtube.com/watch?v=jNQXAC9IVRw",
            "youtu.be/jNQXAC9IVRw",
            "  https://youtu.be/jNQXAC9IVRw\n",
            // With the playlist it was found in: it is the video all the same.
            "https://www.youtube.com/watch?v=jNQXAC9IVRw&list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w",
            "https://www.youtube.com/watch?v=jNQXAC9IVRw&list=RDjNQXAC9IVRw&start_radio=1",
            "https://youtu.be/jNQXAC9IVRw?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w",
        ] {
            let found = address(written).expect(written).expect(written);
            assert_eq!(found.text(), video, "{written}");
            assert_eq!((found.site, found.kind), (Site::YouTube, Kind::Track));
            assert_eq!(found.trouble(), None);
        }
        let found = address(video).unwrap().unwrap();
        assert_eq!(found.as_path(), PathBuf::from(video));
        assert_eq!(found.short(), "youtube.com/watch?v=jNQXAC9IVRw");
        assert_eq!(
            found.picture().as_deref(),
            Some("https://i.ytimg.com/vi/jNQXAC9IVRw/mqdefault.jpg")
        );
        // What it is written as here reads back as itself.
        assert_eq!(address_of(&found.as_path()), Some(found));
    }

    #[test]
    fn a_playlist_of_youtube_is_known_too() {
        let list = "https://www.youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w";
        for written in [
            list,
            "https://youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w&si=abc",
            "https://music.youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w",
            "https://www.youtube.com/watch?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w",
            "https://www.youtube.com/embed/videoseries?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w",
            "youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w",
        ] {
            let found = address(written).expect(written).expect(written);
            assert_eq!(found.text(), list, "{written}");
            assert_eq!((found.site, found.kind), (Site::YouTube, Kind::List));
            assert_eq!(found.picture(), None);
        }
    }

    #[test]
    fn an_address_of_youtube_that_names_nothing_to_play_says_so() {
        let neither = "it names neither a video nor a playlist of YouTube";
        for (written, why) in [
            ("https://www.youtube.com/", neither),
            ("https://www.youtube.com/@jawed", neither),
            (
                "https://www.youtube.com/channel/UC4QobU6STFB0P71PMvOGN5A",
                neither,
            ),
            ("https://www.youtube.com/results?search_query=zoo", neither),
            ("https://www.youtube.com/feed/library", neither),
            ("https://www.youtube.com/clip/UgkxAbCdEfGh", neither),
            ("https://www.youtube.com/channel/UC4Qob?list=PLabc", neither),
            ("youtube.com", neither),
            (
                "https://www.youtube.com/watch?v=short",
                "that is not what YouTube calls a video",
            ),
            (
                "https://www.youtube.com/watch?v=",
                "that is not what YouTube calls a video",
            ),
            (
                "https://www.youtube.com/watch?v=jNQXAC9IVRw12",
                "that is not what YouTube calls a video",
            ),
            (
                "https://www.youtube.com/watch?v=jNQXAC9IV;w",
                "that is not what YouTube calls a video",
            ),
            (
                "https://youtu.be/",
                "that is not what YouTube calls a video",
            ),
            (
                "https://www.youtube.com/shorts/a%20b",
                "that is not what YouTube calls a video",
            ),
            (
                "https://www.youtube.com/playlist?list=",
                "that is not what YouTube calls a playlist",
            ),
            (
                "https://www.youtube.com/playlist?list=a b",
                "that is not what YouTube calls a playlist",
            ),
            (
                "https://www.youtube.com/playlist?list=$(reboot)",
                "that is not what YouTube calls a playlist",
            ),
        ] {
            assert_eq!(address(written), Some(Err(why.to_string())), "{written}");
        }
    }

    #[test]
    fn an_address_of_spotify_is_known_and_cannot_be_played_yet() {
        let track = "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT";
        for written in [
            "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
            "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT",
            "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT?si=0123456789abcdef",
            "https://open.spotify.com/intl-de/track/4cOdK2wGLETKBW3PvgPWqT",
            "https://open.spotify.com/embed/track/4cOdK2wGLETKBW3PvgPWqT",
            "open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT",
        ] {
            let found = address(written).expect(written).expect(written);
            assert_eq!(found.text(), track, "{written}");
            assert_eq!((found.site, found.kind), (Site::Spotify, Kind::Track));
            assert_eq!(
                found.trouble().as_deref(),
                Some("edm does not play from Spotify yet")
            );
            assert_eq!(found.picture(), None);
        }
        for (written, what) in [
            ("spotify:album:1DFixLWuPkv3KT3TnV35m3", "album"),
            (
                "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M",
                "playlist",
            ),
            (
                "spotify:user:someone:playlist:37i9dQZF1DXcBWIGoYBM5M",
                "playlist",
            ),
            (
                "https://open.spotify.com/user/someone/playlist/37i9dQZF1DXcBWIGoYBM5M",
                "playlist",
            ),
            ("spotify:artist:0gxyHStUsqpMadRV0Di1Qt", "artist"),
            (
                "https://open.spotify.com/show/4rOoJ6Egrf8K2IrywzwOMk",
                "show",
            ),
        ] {
            let found = address(written).expect(written).expect(written);
            assert_eq!(found.kind, Kind::List, "{written}");
            assert!(
                found
                    .text()
                    .starts_with(&format!("https://open.spotify.com/{what}/")),
                "{written}"
            );
        }
        let found = address("spotify:episode:512ojhOuo1ktJprKbVcKyQ")
            .unwrap()
            .unwrap();
        assert_eq!(found.kind, Kind::Track);

        let nothing = Some(Err(
            "it names nothing of Spotify that could be played".to_string()
        ));
        for written in [
            "spotify:",
            "spotify:track",
            "spotify:track:tooshort",
            "spotify:track:4cOdK2wGLETKBW3PvgPWq!",
            "spotify:search:rick astley",
            "https://open.spotify.com/",
            "https://open.spotify.com/search/rick",
            "https://www.spotify.com/us/premium/",
        ] {
            assert_eq!(address(written), nothing, "{written}");
        }
        assert_eq!(
            address("https://spotify.link/AbCdEfGhIj"),
            Some(Err(
                "a short link of Spotify does not say what it leads to".into()
            ))
        );
    }

    #[test]
    fn any_other_address_of_the_web_is_turned_away_and_a_path_is_none() {
        let elsewhere = Some(Err(
            "edm plays from YouTube, and from nowhere else on the net".to_string(),
        ));
        for written in [
            "https://example.com/song.mp3",
            "http://radio.example:8000/stream",
            "https://vimeo.com/123456",
            "https://notyoutube.com/watch?v=jNQXAC9IVRw",
            "https://youtube.com.evil.example/watch?v=jNQXAC9IVRw",
            // A name to give the machine, made to look like the machine.
            "https://www.youtube.com@evil.example/watch?v=jNQXAC9IVRw",
            "https://",
        ] {
            assert_eq!(address(written), elsewhere, "{written}");
        }
        for path in [
            "/music/song.mp3",
            "song.mp3",
            "Re: Stacks.mp3",
            "",
            "example.com/song.mp3",
            "notyoutube.com/watch?v=jNQXAC9IVRw",
            "ftp://example.com/song.mp3",
            "file:///music/song.mp3",
            "rtsp://camera/1",
            "/music/youtube.com/watch?v=jNQXAC9IVRw",
        ] {
            assert_eq!(address(path), None, "{path}");
        }
        // The place of a file in a playlist starts at the root, and is never taken for
        // an address.
        assert!(is_address(Path::new(
            "https://www.youtube.com/watch?v=jNQXAC9IVRw"
        )));
        assert!(!is_address(Path::new("/music/https://x.mp3")));
        assert!(!is_address(Path::new("")));
        assert_eq!(address_of(Path::new("/music/song.mp3")), None);
        assert_eq!(address_of(Path::new("https://example.com/song.mp3")), None);
    }

    #[test]
    fn what_yt_dlp_says_of_a_track_is_read() {
        let answer = json::parse(&track("Me at the zoo", 19)).unwrap();
        assert_eq!(
            facts_in(&answer),
            Facts {
                title: Some("Me at the zoo".into()),
                duration: Some(19.0),
                live: false
            }
        );
        let stream = stream_in(&answer).expect("a stream");
        assert!(
            stream
                .url
                .starts_with("https://rr2---sn.googlevideo.example/")
        );
        assert_eq!(
            stream.headers,
            [
                ("User-Agent".to_string(), "Mozilla/5.0 (test)".to_string()),
                ("Accept".to_string(), "*/*".to_string())
            ]
        );
        assert!(stream.input().is_some());

        // A stream that is live: its title has the time of asking after it, and the title
        // as it stands at the site is the other one. It has no length.
        let live = json::parse(
            r#"{"title": "lofi radio 2026-11-24 13:49", "fulltitle": "lofi radio",
                "is_live": true, "live_status": "is_live", "duration": 12345,
                "url": "https://manifest.googlevideo.example/api/manifest/hls_playlist/expire/1/x.m3u8"}"#,
        )
        .unwrap();
        assert_eq!(
            facts_in(&live),
            Facts {
                title: Some("lofi radio".into()),
                duration: None,
                live: true
            }
        );
        assert_eq!(stream_in(&live).expect("a stream").headers, []);

        // The song of an artist as YouTube itself puts it up: the channel names the artist.
        let topic = |title: &str| {
            let line = format!(
                r#"{{"title": "{title}", "channel": "Daft Punk - Topic", "duration": 248}}"#
            );
            facts_in(&json::parse(&line).unwrap()).title
        };
        assert_eq!(
            topic("Around the World").as_deref(),
            Some("Daft Punk - Around the World")
        );
        assert_eq!(
            topic("daft punk: Da Funk").as_deref(),
            Some("daft punk: Da Funk")
        );
        // With nothing said, nothing is known.
        assert_eq!(facts_in(&json::parse("{}").unwrap()), Facts::default());
        let blank = json::parse(r#"{"title": "  ", "duration": 0}"#).unwrap();
        assert_eq!(facts_in(&blank), Facts::default());
    }

    #[test]
    fn a_stream_that_is_no_address_of_the_web_is_not_taken() {
        let with = |url: &str| json::parse(&format!(r#"{{"url": "{url}"}}"#)).unwrap();
        for url in [
            "file:///etc/passwd",
            "/etc/passwd",
            "concat:/etc/passwd|/etc/hosts",
            "pipe:0",
            "-i",
            "lavfi:anullsrc",
            "rtmp://example.com/live",
            "",
            "https://example.com/a b",
            "https://example.com/a\\nb",
            "HTTPS://example.com/a",
        ] {
            assert_eq!(stream_in(&with(url)), None, "{url}");
        }
        assert_eq!(stream_in(&json::parse("{}").unwrap()), None);
        assert_eq!(stream_in(&json::parse(r#"{"url": 7}"#).unwrap()), None);
        assert!(stream_in(&with("http://example.com/a")).is_some());
    }

    #[test]
    fn a_stream_says_in_its_address_how_long_it_holds_good() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let hours = |hours: u64| Duration::from_secs(hours * 3600);
        let in_six = 1_000_000 + 6 * 3600;
        // Six hours, less the time kept in hand.
        assert_eq!(
            good_for(
                &format!("https://x/videoplayback?expire={in_six}&ei=abc"),
                now
            ),
            hours(6) - MARGIN
        );
        // A stream that is live says it another way.
        assert_eq!(
            good_for(
                &format!("https://x/api/manifest/hls_playlist/expire/{in_six}/ei/a"),
                now
            ),
            hours(6) - MARGIN
        );
        // One that has run out, or is about to, is good for nothing.
        assert_eq!(good_for("https://x/v?expire=999999", now), Duration::ZERO);
        assert_eq!(good_for("https://x/v?expire=1000300", now), Duration::ZERO);
        // One that claims years is believed for hours.
        assert_eq!(
            good_for("https://x/v?expire=99999999999", now),
            FRESH_AT_MOST
        );
        // One that does not say is given a while.
        assert_eq!(good_for("https://x/v?id=7", now), FRESH);
        assert_eq!(good_for("https://x/v?expire=soon", now), FRESH);
    }

    #[test]
    fn of_all_yt_dlp_prints_when_it_fails_the_reason_is_kept() {
        for (printed, why) in [
            (
                "ERROR: [youtube] aaaaaaaaaaa: This video is unavailable\n",
                "this video is unavailable",
            ),
            (
                "WARNING: [youtube] something else\nERROR: [youtube] abc: Private video. Sign in if you've been granted access to this video\n",
                "private video",
            ),
            (
                "ERROR: [youtube] abc: Sign in to confirm you\u{2019}re not a bot. Use --cookies-from-browser or --cookies for the authentication. See  https://github.com/yt-dlp/yt-dlp/wiki/FAQ  for how",
                "sign in to confirm you\u{2019}re not a bot",
            ),
            (
                "ERROR: [youtube:tab] PLaaa: Unable to download API page: HTTP Error 400: Bad Request (caused by <HTTPError 400: Bad Request>)",
                "unable to download API page: HTTP Error 400: Bad Request",
            ),
            (
                "ERROR: [youtube] jNQXAC9IVRw: Unable to download API page: HTTPSConnection(host='www.youtube.com', port=443): Failed to resolve 'www.youtube.com' ([Errno -3] Temporary failure in name resolution) (caused by TransportError(\"...\"))",
                "the net cannot be reached",
            ),
            (
                "ERROR: [youtube] abc: Unable to download webpage: <urlopen error [Errno 101] Network is unreachable>",
                "the net cannot be reached",
            ),
            (
                "ERROR: [youtube] abc: Unable to download webpage: The read operation timed out",
                "the net cannot be reached",
            ),
            (
                "ERROR: HTTP Error 429: Too Many Requests",
                "HTTP Error 429: Too Many Requests",
            ),
            (
                "ERROR: [youtube] abc: YouTube said: not for you.",
                "YouTube said: not for you",
            ),
            (
                "ERROR: Unsupported URL: https://example.com/",
                "unsupported URL: https://example.com/",
            ),
            // With no error among its lines, the last line is all there is to go by.
            (
                "Traceback (most recent call last):\nKeyError: 'url'\n",
                "KeyError: 'url'",
            ),
            ("", "yt-dlp failed, and did not say why"),
            ("\n  \n", "yt-dlp failed, and did not say why"),
            ("ERROR: ", "yt-dlp failed, and did not say why"),
        ] {
            assert_eq!(why_failed(printed), why, "{printed}");
        }
    }

    #[test]
    fn a_track_is_asked_about_once_and_the_answer_kept() {
        let asked = Arc::new(AtomicUsize::new(0));
        let net = {
            let asked = Arc::clone(&asked);
            answering(move |address| {
                asked.fetch_add(1, Ordering::SeqCst);
                assert_eq!(address, "https://www.youtube.com/watch?v=jNQXAC9IVRw");
                Ok(track("Me at the zoo", 19))
            })
        };
        assert_eq!(net.peek(&zoo()), None);
        assert!(!net.ready(&zoo()));
        let facts = net.facts(&zoo()).expect("facts");
        assert_eq!(facts.title.as_deref(), Some("Me at the zoo"));
        assert_eq!(net.peek(&zoo()), Some(facts));
        assert!(net.ready(&zoo()));
        let stream = net.stream(&zoo(), &|| true).expect("a stream");
        assert!(stream.url.contains("videoplayback"));
        net.facts(&zoo()).expect("facts again");
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        // A stream that gave no sound is forgotten, and asked for anew. What the track is
        // called is kept meanwhile.
        net.spoil(&zoo());
        assert!(!net.ready(&zoo()));
        assert!(net.peek(&zoo()).is_some());
        net.facts(&zoo()).expect("facts are still known");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        net.stream(&zoo(), &|| true).expect("another stream");
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn what_yt_dlp_is_told_is_the_track_alone_and_how_to_ask() {
        let told = Arc::new(Mutex::new(Vec::new()));
        let reached = Arc::new(AtomicUsize::new(0));
        let net = {
            let (told, reached) = (Arc::clone(&told), Arc::clone(&reached));
            let ask = move |arguments: &[String], limit: Duration, each: &mut dyn FnMut(&str)| {
                assert_eq!(limit, ASK_LIMIT);
                told.lock().unwrap().push(arguments.to_vec());
                // A line that is not the answer, as a setting of the user's could add.
                each("[debug] something of no interest");
                each(&track("Me at the zoo", 19));
                Ok(())
            };
            let reach = move || {
                reached.fetch_add(1, Ordering::SeqCst);
                Some(true)
            };
            Net::asking_with(Box::new(ask), Box::new(reach))
        };
        net.facts(&zoo()).expect("facts");
        net.facts(&other("aaaaaaaaaaa")).expect("facts");
        let told = told.lock().unwrap();
        let wanted: Vec<String> = [
            "--simulate",
            "--no-warnings",
            "--socket-timeout",
            "15",
            "--force-ipv4",
            "--no-playlist",
            "--no-flat-playlist",
            "-f",
            FORMAT,
            "--print",
            TRACK,
            "--",
            "https://www.youtube.com/watch?v=jNQXAC9IVRw",
        ]
        .map(String::from)
        .into();
        assert_eq!(told[0], wanted);
        // Which way gets through is found out once.
        assert_eq!(reached.load(Ordering::SeqCst), 1);
        assert!(told[1].contains(&"--force-ipv4".to_string()));
    }

    #[test]
    fn where_ipv6_gets_through_nothing_is_said_of_it_and_what_is_unknown_is_asked_again() {
        let told = Arc::new(Mutex::new(Vec::new()));
        let answers = Arc::new(Mutex::new(vec![Some(false), None, None]));
        let net = {
            let (told, answers) = (Arc::clone(&told), Arc::clone(&answers));
            let ask = move |arguments: &[String], _: Duration, each: &mut dyn FnMut(&str)| {
                told.lock()
                    .unwrap()
                    .push(arguments.contains(&"--force-ipv4".to_string()));
                each(&track("x", 1));
                Ok(())
            };
            let reach = move || answers.lock().unwrap().pop().expect("asked too often");
            Net::asking_with(Box::new(ask), Box::new(reach))
        };
        // Twice it cannot be told, and the third time IPv6 is found to get through. It is
        // not looked into for every track: one that cannot be told is left at that for
        // a while.
        let long_ago = Instant::now().checked_sub(LOOK_AGAIN + Duration::from_secs(1));
        let ids = [
            "aaaaaaaaaaa",
            "bbbbbbbbbbb",
            "ccccccccccc",
            "ddddddddddd",
            "eeeeeeeeeee",
        ];
        net.facts(&other(ids[0])).expect("facts");
        net.facts(&other(ids[1])).expect("facts");
        assert_eq!(
            answers.lock().unwrap().len(),
            2,
            "it was looked into again at once"
        );
        net.v4_only.lock().unwrap().1 = long_ago;
        net.facts(&other(ids[2])).expect("facts");
        assert_eq!(answers.lock().unwrap().len(), 1);
        net.v4_only.lock().unwrap().1 = long_ago;
        net.facts(&other(ids[3])).expect("facts");
        // Once it is known, it is known, however long ago that was.
        net.v4_only.lock().unwrap().1 = long_ago;
        net.facts(&other(ids[4])).expect("facts");
        assert_eq!(*told.lock().unwrap(), [false; 5]);
        assert!(answers.lock().unwrap().is_empty());
    }

    #[test]
    fn a_track_that_cannot_be_had_says_why_and_is_asked_about_again_when_wanted() {
        let asked = Arc::new(AtomicUsize::new(0));
        let net = {
            let asked = Arc::clone(&asked);
            answering(move |_| {
                asked.fetch_add(1, Ordering::SeqCst);
                Err("ERROR: [youtube] jNQXAC9IVRw: This video is unavailable".into())
            })
        };
        assert_eq!(net.facts(&zoo()), Err("this video is unavailable".into()));
        assert_eq!(net.peek(&zoo()), None);
        assert!(!net.ready(&zoo()));
        // One who wants to play it asks again at once.
        assert_eq!(
            net.stream(&zoo(), &|| true),
            Err("this video is unavailable".into())
        );
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        // One who no longer waits is told so, and nothing is asked for them.
        assert_eq!(net.stream(&zoo(), &|| false), Err(NOT_WANTED.into()));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        assert_eq!(
            unasked().facts(&zoo()),
            Err("nothing is to be asked in this test".into())
        );
    }

    #[test]
    fn an_answer_that_says_nothing_or_names_no_stream_is_no_answer() {
        let says = |line: &'static str| answering(move |_| Ok(line.to_string()));
        assert_eq!(
            says("not json at all").facts(&zoo()),
            Err("yt-dlp had nothing to say of it".into())
        );
        assert_eq!(
            says("[1, 2, 3]").facts(&zoo()),
            Err("yt-dlp had nothing to say of it".into())
        );
        assert_eq!(
            says(r#"{"title": "No stream"}"#).facts(&zoo()),
            Err("yt-dlp named no stream that can be read".into())
        );
        assert_eq!(
            says(r#"{"title": "A file", "url": "file:///etc/passwd"}"#).stream(&zoo(), &|| true),
            Err("yt-dlp named no stream that can be read".into())
        );
        // A stream that has run out as it comes in: it is not asked for over and over.
        let asked = Arc::new(AtomicUsize::new(0));
        let net = {
            let asked = Arc::clone(&asked);
            answering(move |_| {
                asked.fetch_add(1, Ordering::SeqCst);
                Ok(track_until("Stale", 60, -5))
            })
        };
        assert_eq!(
            net.stream(&zoo(), &|| true),
            Err("its stream ran out as it was found".into())
        );
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        // What it is called was found out all the same.
        assert_eq!(net.facts(&zoo()).unwrap().title.as_deref(), Some("Stale"));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    /// A net that holds every asker until word is sent, and counts those it holds.
    fn held() -> (
        Arc<Net>,
        Arc<AtomicUsize>,
        mpsc::Sender<Result<String, String>>,
    ) {
        let asking = Arc::new(AtomicUsize::new(0));
        let (send, answers) = mpsc::channel::<Result<String, String>>();
        let answers = Mutex::new(answers);
        let net = {
            let asking = Arc::clone(&asking);
            answering(move |_| {
                asking.fetch_add(1, Ordering::SeqCst);
                answers.lock().unwrap().recv().expect("an answer is sent")
            })
        };
        (Arc::new(net), asking, send)
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn many_who_want_the_same_track_are_answered_by_one_asking() {
        let (net, asking, answer) = held();
        let waiting: Vec<_> = (0..6)
            .map(|n| {
                let net = Arc::clone(&net);
                thread::spawn(move || match n % 2 {
                    0 => net.facts(&zoo()).map(|facts| facts.title),
                    _ => net.stream(&zoo(), &|| true).map(|_| None),
                })
            })
            .collect();
        wait_for("the first to ask", || asking.load(Ordering::SeqCst) == 1);
        thread::sleep(Duration::from_millis(150));
        assert_eq!(asking.load(Ordering::SeqCst), 1, "it was asked about twice");
        answer.send(Ok(track("Me at the zoo", 19))).unwrap();
        for waiting in waiting {
            assert!(waiting.join().unwrap().is_ok());
        }
        assert_eq!(asking.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn those_who_wait_for_an_asking_that_fails_are_told_and_do_not_ask_again() {
        let (net, asking, answer) = held();
        let waiting: Vec<_> = (0..4)
            .map(|_| {
                let net = Arc::clone(&net);
                thread::spawn(move || net.stream(&zoo(), &|| true))
            })
            .collect();
        wait_for("the first to ask", || asking.load(Ordering::SeqCst) == 1);
        thread::sleep(Duration::from_millis(100));
        answer
            .send(Err("ERROR: [youtube] x: Private video".into()))
            .unwrap();
        for waiting in waiting {
            assert_eq!(waiting.join().unwrap(), Err("private video".into()));
        }
        assert_eq!(asking.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn one_who_stops_waiting_is_let_go_while_the_asking_goes_on() {
        let (net, asking, answer) = held();
        let first = {
            let net = Arc::clone(&net);
            thread::spawn(move || net.facts(&zoo()))
        };
        wait_for("the first to ask", || asking.load(Ordering::SeqCst) == 1);
        // A second wants the stream, and gives up on it after a moment.
        let wanted = Arc::new(AtomicBool::new(true));
        let second = {
            let (net, wanted) = (Arc::clone(&net), Arc::clone(&wanted));
            thread::spawn(move || net.stream(&zoo(), &|| wanted.load(Ordering::SeqCst)))
        };
        thread::sleep(Duration::from_millis(100));
        wanted.store(false, Ordering::SeqCst);
        assert_eq!(second.join().unwrap(), Err(NOT_WANTED.into()));
        answer.send(Ok(track("Me at the zoo", 19))).unwrap();
        assert!(first.join().unwrap().is_ok());
        // The answer is there for whoever comes back for it.
        assert!(net.ready(&zoo()));
        assert_eq!(asking.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn no_more_than_a_few_tracks_are_asked_about_at_the_same_time() {
        let (net, asking, answer) = held();
        let ids = [
            "aaaaaaaaaaa",
            "bbbbbbbbbbb",
            "ccccccccccc",
            "ddddddddddd",
            "eeeeeeeeeee",
        ];
        let waiting: Vec<_> = ids
            .iter()
            .map(|id| {
                let (net, address) = (Arc::clone(&net), other(id));
                thread::spawn(move || net.facts(&address))
            })
            .collect();
        wait_for("the askers to begin", || {
            asking.load(Ordering::SeqCst) == ASKS_AT_ONCE
        });
        thread::sleep(Duration::from_millis(150));
        assert_eq!(asking.load(Ordering::SeqCst), ASKS_AT_ONCE);
        for _ in ids {
            answer.send(Ok(track("One of five", 5))).unwrap();
        }
        for waiting in waiting {
            assert!(waiting.join().unwrap().is_ok());
        }
        assert_eq!(asking.load(Ordering::SeqCst), ids.len());
    }

    #[test]
    fn the_track_that_comes_next_is_asked_about_ahead_of_time_and_only_once() {
        let (net, asking, answer) = held();
        // Said every time round the loop of the player.
        for _ in 0..50 {
            net.warm(&zoo());
        }
        wait_for("the asking to begin", || asking.load(Ordering::SeqCst) == 1);
        for _ in 0..50 {
            net.warm(&zoo());
        }
        // One has set out to ask, however often it was said: the net is held by this
        // test and by that one, and by nobody else.
        assert_eq!(net.lock().ahead.len(), 1);
        assert_eq!(Arc::strong_count(&net), 2);
        answer.send(Ok(track("Me at the zoo", 19))).unwrap();
        wait_for("the answer", || net.ready(&zoo()));
        wait_for("the asker to be done", || net.lock().ahead.is_empty());
        for _ in 0..50 {
            net.warm(&zoo());
        }
        thread::sleep(Duration::from_millis(100));
        assert_eq!(asking.load(Ordering::SeqCst), 1);
        assert!(net.lock().ahead.is_empty());

        // One that cannot be had is left alone for a while, and not asked about every
        // time round.
        let gone = other("aaaaaaaaaaa");
        net.warm(&gone);
        wait_for("the second asking", || asking.load(Ordering::SeqCst) == 2);
        answer
            .send(Err("ERROR: [youtube] x: This video is unavailable".into()))
            .unwrap();
        wait_for("the refusal", || {
            net.lock().failed.contains_key(gone.text())
        });
        for _ in 0..50 {
            net.warm(&gone);
        }
        thread::sleep(Duration::from_millis(100));
        assert_eq!(asking.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn an_asking_that_falls_over_leaves_the_address_to_be_asked_about_again() {
        let fall = Arc::new(AtomicBool::new(true));
        let net = {
            let fall = Arc::clone(&fall);
            Arc::new(answering(move |_| {
                assert!(!fall.load(Ordering::SeqCst), "this asking falls over");
                Ok(track("Me at the zoo", 19))
            }))
        };
        let fallen = {
            let net = Arc::clone(&net);
            thread::spawn(move || net.facts(&zoo()))
        };
        assert!(fallen.join().is_err());
        assert!(net.lock().asking.is_empty());
        fall.store(false, Ordering::SeqCst);
        assert!(net.facts(&zoo()).is_ok());
    }

    fn chill() -> Address {
        address("https://www.youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w")
            .expect("an address")
            .expect("of a playlist")
    }

    #[test]
    fn a_playlist_hands_over_its_tracks_with_what_it_says_of_each() {
        let told = Arc::new(Mutex::new(Vec::new()));
        let net = {
            let told = Arc::clone(&told);
            let ask = move |arguments: &[String], limit: Duration, each: &mut dyn FnMut(&str)| {
                assert_eq!(limit, LIST_LIMIT);
                told.lock().unwrap().push(arguments.to_vec());
                for line in [
                    listed("wOMwO5T3yT4", "\\uff33\\uff30\\uff21\\uff23\\uff25 TRIP", 2247),
                    // What a playlist holds of a video that is private, or was taken down.
                    r#"{"id": "privatevid1", "title": "[Private video]", "ie_key": "Youtube"}"#.into(),
                    r#"{"id": "deletedvid1", "title": "[Deleted video]", "ie_key": "Youtube"}"#.into(),
                    // A list inside the list, and something that names nothing.
                    r#"{"id": "PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w", "title": "Another list", "ie_key": "YoutubeTab"}"#.into(),
                    r#"{"id": "aaaaaaaaaaa", "title": "No video", "ie_key": "YoutubeTab"}"#.into(),
                    r#"{"title": "No name"}"#.into(),
                    "not a line of the answer".into(),
                    // One that is live has no length, and one may have no title.
                    r#"{"id": "rFZHOHl-L8A", "title": "lofi radio", "ie_key": "Youtube"}"#.into(),
                    r#"{"id": "jNQXAC9IVRw", "duration": 19.0}"#.into(),
                ] {
                    each(&line);
                }
                Ok(())
            };
            Net::asking_with(Box::new(ask), Box::new(|| Some(false)))
        };
        let mut tracks = Vec::new();
        let read = net
            .list(&chill(), &mut |listed| tracks.push(listed))
            .unwrap();
        assert_eq!(
            read,
            ListRead {
                title: Some("A list of the test".into()),
                tracks: 3,
                left_out: 5,
            }
        );
        let listed: Vec<_> = tracks
            .iter()
            .map(|track| (track.address.text(), track.title.as_deref(), track.duration))
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "https://www.youtube.com/watch?v=wOMwO5T3yT4",
                    Some("ＳＰＡＣＥ TRIP"),
                    Some(2247.0)
                ),
                (
                    "https://www.youtube.com/watch?v=rFZHOHl-L8A",
                    Some("lofi radio"),
                    None
                ),
                (
                    "https://www.youtube.com/watch?v=jNQXAC9IVRw",
                    None,
                    Some(19.0)
                ),
            ]
        );
        assert!(tracks.iter().all(|track| track.address.kind == Kind::Track));
        let wanted: Vec<String> = [
            "--simulate",
            "--no-warnings",
            "--socket-timeout",
            "15",
            "--yes-playlist",
            "--flat-playlist",
            "--print",
            LISTED,
            "--",
            "https://www.youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w",
        ]
        .map(String::from)
        .into();
        assert_eq!(told.lock().unwrap()[0], wanted);
        // Nothing of this is taken for what the tracks themselves have to say.
        assert_eq!(net.peek(&tracks[0].address), None);
    }

    #[test]
    fn a_playlist_that_is_empty_or_cannot_be_read_says_so() {
        let net = listing(|address| match address {
            a if a.ends_with("list=PLempty") => Ok(Vec::new()),
            _ => Err("ERROR: [youtube:tab] PLgone: The playlist does not exist.".into()),
        });
        let empty = address("https://www.youtube.com/playlist?list=PLempty")
            .unwrap()
            .unwrap();
        let mut none = |_: Listed| panic!("an empty playlist handed a track over");
        assert_eq!(net.list(&empty, &mut none), Ok(ListRead::default()));
        assert_eq!(
            net.list(&chill(), &mut none),
            Err("the playlist does not exist".into())
        );
        // A net of a test has nothing against being asked. The one that asks yt-dlp has,
        // where yt-dlp is not there, and what it has against it is one thing every time.
        assert_eq!(net.trouble(), None);
        assert_eq!(Net::new().trouble(), tool_trouble());
        assert_eq!(
            testing::with_nobody_to_ask().trouble().as_deref(),
            Some("yt-dlp is not installed, and it is what finds the sound of YouTube")
        );
    }

    #[test]
    fn names_are_looked_up_briskly_unless_the_environment_says_how() {
        assert_eq!(lookup_settings(None), Some("timeout:1 attempts:3"));
        // Whoever started the program has said how they want it, and that stands, also
        // where they have said nothing in particular.
        assert_eq!(lookup_settings(Some(OsStr::new("timeout:5"))), None);
        assert_eq!(lookup_settings(Some(OsStr::new("single-request"))), None);
        assert_eq!(lookup_settings(Some(OsStr::new(""))), None);
    }

    #[test]
    fn yt_dlp_is_there_if_the_shell_would_find_it_and_could_run_it() {
        use crate::library::testing::Scratch;
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new();
        let (empty, other, bin) = (
            scratch.folder("empty"),
            scratch.folder("other"),
            scratch.folder("bin"),
        );
        let among = |folders: &[&Path]| tool_is_among(&env::join_paths(folders).unwrap());
        assert!(!among(&[]));
        assert!(!among(&[&empty, &scratch.path().join("not there")]));
        // A file of that name that may not be run is not it, and neither is a folder.
        let tool = scratch.written("bin/yt-dlp");
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o644)).unwrap();
        scratch.folder("other/yt-dlp");
        assert!(!among(&[&empty, &other, &bin]));
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(among(&[&empty, &other, &bin]));
        assert!(among(&[&bin]));
        assert!(!among(&[&empty, &other]));
        // A link to it counts as what it leads to.
        std::os::unix::fs::symlink(&tool, empty.join("yt-dlp")).unwrap();
        assert!(among(&[&empty]));
    }

    fn arguments(of: &[&str]) -> Vec<String> {
        of.iter().map(|argument| argument.to_string()).collect()
    }

    #[test]
    fn the_program_that_is_asked_has_its_lines_handed_on_and_its_reason_kept() {
        let limit = Duration::from_secs(20);
        let mut lines = Vec::new();
        let script = "echo one; echo two >&2; echo three";
        let ran = run("sh", &arguments(&["-c", script]), limit, &mut |line| {
            lines.push(line.to_string())
        });
        assert_eq!(ran, Ok(()));
        assert_eq!(lines, ["one", "three"]);

        let script = "echo half; echo 'ERROR: [youtube] abc: Private video' >&2; exit 1";
        let mut lines = Vec::new();
        let ran = run("sh", &arguments(&["-c", script]), limit, &mut |line| {
            lines.push(line.to_string())
        });
        assert_eq!(ran, Err("private video".into()));
        assert_eq!(lines, ["half"]);

        // More than a pipe holds, on both sides at once: neither side waits for the other.
        let script = "i=0; while [ $i -lt 4000 ]; do echo \"line $i of the answer, padded out\"; \
                      echo \"a complaint, number $i, padded out as well\" >&2; i=$((i+1)); done";
        let mut count = 0;
        let ran = run("sh", &arguments(&["-c", script]), limit, &mut |_| {
            count += 1
        });
        assert_eq!(ran, Ok(()));
        assert_eq!(count, 4000);
    }

    #[test]
    fn a_program_that_takes_too_long_is_ended_and_one_that_is_not_there_says_so() {
        let began = Instant::now();
        let ran = run(
            "sh",
            &arguments(&["-c", "echo begun; sleep 30; echo never"]),
            Duration::from_millis(300),
            &mut |line| assert_eq!(line, "begun"),
        );
        assert_eq!(ran, Err("yt-dlp took too long to answer".into()));
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "it was waited for"
        );

        let ran = run(
            "edm-test-no-such-program",
            &[],
            Duration::from_secs(5),
            &mut |_| {},
        );
        assert_eq!(
            ran,
            Err("yt-dlp is not installed, and it is what finds the sound of YouTube".into())
        );
    }

    #[test]
    fn the_sound_engine_is_handed_a_way_to_find_a_track_and_none_for_a_file() {
        let net = Arc::new(answering(|address| match address {
            a if a.ends_with("v=jNQXAC9IVRw") => Ok(track("Me at the zoo", 19)),
            _ => Err("ERROR: [youtube] x: This video is unavailable".into()),
        }));
        let finder = finder(&net);
        assert!(finder(Path::new("/music/song.mp3")).is_none());
        let find = finder(Path::new("https://www.youtube.com/watch?v=jNQXAC9IVRw"))
            .expect("a way to find it");
        assert!(find(&|| true).is_ok());
        let find = finder(Path::new("https://www.youtube.com/watch?v=aaaaaaaaaaa"))
            .expect("a way to find it");
        assert_eq!(find(&|| true), Err("this video is unavailable".into()));
        // One that is not wanted by the time it is looked for is not asked about.
        let find = finder(Path::new("https://www.youtube.com/watch?v=bbbbbbbbbbb"))
            .expect("a way to find it");
        assert_eq!(find(&|| false), Err(NOT_WANTED.into()));
        assert!(
            !net.lock()
                .failed
                .contains_key("https://www.youtube.com/watch?v=bbbbbbbbbbb")
        );
        // An address in a playlist that names nothing.
        let find = finder(Path::new("https://www.youtube.com/feed/library")).expect("a way");
        assert_eq!(
            find(&|| true),
            Err("it is no address of anything to play".into())
        );
    }
}
