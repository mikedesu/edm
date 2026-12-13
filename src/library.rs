//! Music as it lies on disk: which files are music, what a folder holds, and the order to
//! put it in.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::iter::Peekable;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{self, Path, PathBuf};
use std::str::Chars;
use std::thread;

use crate::NAME;
use crate::net::{self, Kind};

/// How the names of files end that are taken for music when a folder is looked through:
/// sound in the usual formats, tracker modules, and the music of old games. A file that is
/// named outright is played whatever it is called, if a look into it finds sound there.
const MUSIC: &[&str] = &[
    "mp3", "flac", "m4a", "m4b", "aac", "ogg", "oga", "opus", "wav", "wma", "aiff", "aif", "ape",
    "wv", "mka", "mpc", "mp2", "ac3", "weba", "caf", "tta", "mod", "xm", "s3m", "it", "nsf", "spc",
    "vgm", "vgz", "gbs",
];

/// The most names that are looked at in one search for the music under a folder. A library
/// of a hundred thousand files stays well under it, and a search set off on the whole disk by
/// mistake is over in about a second.
const SEARCH_LIMIT: usize = 500_000;

/// The file, in the folder for what is remembered, that holds the folder the browser was
/// last in.
const LAST_FOLDER: &str = "folder";

/// How the names of files end that hold a playlist: plain text with a path to a line. The
/// two differ in how the text is meant to be encoded, which makes no difference here: a path
/// is taken as the bytes it is.
const LISTS: &[&str] = &["m3u8", "m3u"];

/// How the name of a playlist ends that this program saves.
const SAVED_AS: &str = "m3u8";

/// The first line of a playlist file. Other players look for it.
const LIST_HEADER: &str = "#EXTM3U";

/// The most refusals that are said one by one when things that were named are turned away.
/// The rest are counted.
const REFUSALS_NAMED: usize = 12;

/// The most files that are looked into at the same time to tell whether they are media.
const LOOKS_AT_ONCE: usize = 8;

/// The longest name a playlist can be saved under, in bytes. A file name can be 255 long
/// on most disks, and the ending has to fit too, on the file and on the one that is
/// written first to take its place.
const NAME_LIMIT: usize = 200;

/// Whether the file at `path` is music, going by its name.
pub fn is_music(path: &Path) -> bool {
    path.extension()
        .and_then(|ending| ending.to_str())
        .is_some_and(|ending| MUSIC.iter().any(|music| ending.eq_ignore_ascii_case(music)))
}

/// Whether the file at `path` is a playlist, going by its name.
pub fn is_list(path: &Path) -> bool {
    path.extension()
        .and_then(|ending| ending.to_str())
        .is_some_and(|ending| LISTS.iter().any(|list| ending.eq_ignore_ascii_case(list)))
}

/// What reading a playlist file came to.
#[derive(Debug, Default, PartialEq)]
pub struct ListRead {
    /// What it names, in order: files, each with its whole path, and tracks on the net,
    /// each as its address.
    pub files: Vec<PathBuf>,
    /// How many lines name something that cannot be played, such as a station on the
    /// net. Those are left out.
    pub left_out: usize,
    /// What it says of the tracks on the net that it names: what each is called, and how
    /// long it is in seconds. Of a file it says nothing that the file does not say better.
    pub known: Vec<Said>,
}

/// What a playlist says of something it names: its place, what it is called, and how long
/// it is in seconds, where it says that.
pub type Said = (PathBuf, String, Option<f64>);

/// Read the playlist file at `path`.
pub fn read_list(path: &Path) -> io::Result<ListRead> {
    let text = fs::read(path)?;
    let whole = path::absolute(path)?;
    Ok(parse_list(&text, whole.parent().unwrap_or(Path::new("/"))))
}

/// What a line of a playlist says of the one after it, where it says something:
/// `#EXTINF:` and then the length in whole seconds, a comma, and what it is called. A
/// length below nought means that it is not known.
fn said_of_next(line: &[u8]) -> Option<(String, Option<f64>)> {
    let said = std::str::from_utf8(line.strip_prefix(b"#EXTINF:")?).ok()?;
    let (length, title) = said.split_once(',')?;
    // The length may have more after it: `123 tvg-id="x"`.
    let seconds = length.split_whitespace().next()?.parse::<f64>().ok();
    let title = title.trim();
    (!title.is_empty()).then(|| {
        let duration = seconds.filter(|seconds| seconds.is_finite() && *seconds > 0.0);
        (title.to_string(), duration)
    })
}

/// Read the text of a playlist that lies in `folder`: a path to a line, where a path that
/// does not start at the root starts at the folder of the playlist. Empty lines and lines
/// that start with `#` say nothing about files. A line may be the address of a track on
/// the net, and then the line before it may say what the track is called.
fn parse_list(text: &[u8], folder: &Path) -> ListRead {
    let mut read = ListRead::default();
    // Some programs put a mark at the very start of a file to say that it is UTF-8.
    let text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(text);
    let mut said = None;
    for line in text.split(|&byte| byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        if line.starts_with(b"#") {
            said = said_of_next(line).or(said);
            continue;
        }
        let said = said.take();
        let written = std::str::from_utf8(line).ok();
        // A track on the net, at a site that is known. A playlist of a site is not gone
        // into from here: what it names would have to be fetched before this one could
        // be shown.
        match written.and_then(net::address) {
            Some(Ok(address)) if address.kind == Kind::Track && address.trouble().is_none() => {
                let place = address.as_path();
                if let Some((title, duration)) = said {
                    read.known.push((place.clone(), title, duration));
                }
                read.files.push(place);
                continue;
            }
            Some(_) => {
                read.left_out += 1;
                continue;
            }
            None => {}
        }
        // A line like `rtsp://…` is an address, and no path however it is read. Some
        // programs write a file that way too, as `file:///…`, and that one is a path.
        match written.and_then(address) {
            Some(Address::File(path)) => read.files.push(path),
            Some(Address::Other(_)) => read.left_out += 1,
            None => read.files.push(folder.join(OsStr::from_bytes(line))),
        }
    }
    read
}

/// What is known of a file or a track when a playlist is written: what it is called, and
/// how long it is. `None` where nothing is known.
pub type Titles<'a> = dyn Fn(&Path) -> Option<(String, Option<f64>)> + 'a;

/// The text of a playlist of `files`, and how many of them had to be left out: a path with
/// a line break in it cannot be written a path to a line. Before a track on the net goes
/// what `titles` knows of it, in the way other players write that too: without it, the
/// playlist would be a row of addresses to whoever reads it, this program included.
fn list_text(files: &[PathBuf], titles: &Titles) -> (Vec<u8>, usize) {
    let mut text = format!("{LIST_HEADER}\n").into_bytes();
    let mut left_out = 0;
    for file in files {
        let path = file.as_os_str().as_bytes();
        if path.contains(&b'\n') || path.contains(&b'\r') {
            left_out += 1;
            continue;
        }
        if net::is_address(file)
            && let Some((title, duration)) = titles(file)
        {
            // One line, whatever the site put into the title.
            let title: String = title
                .chars()
                .map(|letter| if letter.is_control() { ' ' } else { letter })
                .collect();
            let seconds = duration.map_or(-1, |duration| duration.round() as i64);
            text.extend(format!("#EXTINF:{seconds},{}\n", title.trim()).bytes());
        }
        text.extend_from_slice(path);
        text.push(b'\n');
    }
    (text, left_out)
}

/// Write a playlist of `files` to `path`, in place of what is there. Returns how many of
/// the files had to be left out. The new file is written whole beside the old one and then
/// takes its name, so that a failure half way leaves the old one as it was.
pub fn write_list(path: &Path, files: &[PathBuf], titles: &Titles) -> io::Result<usize> {
    let (text, left_out) = list_text(files, titles);
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut beside = path.as_os_str().to_os_string();
    beside.push(format!(".{}.new", std::process::id()));
    let beside = PathBuf::from(beside);
    let written = fs::write(&beside, text).and_then(|()| fs::rename(&beside, path));
    if written.is_err() {
        let _ = fs::remove_file(&beside);
    }
    written.map(|()| left_out)
}

/// What is wrong with `name` as the name to save a playlist under, if anything is. It
/// becomes the name of a file.
pub fn name_trouble(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("a playlist needs a name to be saved under")
    } else if name.contains('/') {
        Some("a name cannot have a / in it")
    } else if name.starts_with('.') {
        Some("a name cannot start with a dot")
    } else if name.chars().any(char::is_control) {
        Some("a name cannot have a line break or the like in it")
    } else if name.len() > NAME_LIMIT {
        Some("that name is too long")
    } else {
        None
    }
}

/// A playlist that has been saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub name: String,
    pub path: PathBuf,
}

/// Compare two names the way a person would put them in order: without regard to capitals,
/// and with a run of digits taken as the number it spells, so that `2 tone` comes before
/// `10 tone`.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut left, mut right) = (a.chars().peekable(), b.chars().peekable());
    loop {
        let order = match (left.peek(), right.peek()) {
            (None, None) => break,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(l), Some(r)) if l.is_ascii_digit() && r.is_ascii_digit() => {
                compare_numbers(&digits(&mut left), &digits(&mut right))
            }
            (Some(&l), Some(&r)) => {
                left.next();
                right.next();
                small(l).cmp(&small(r))
            }
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    // Names that differ only in capitals or in zeros before a number still need an order,
    // and the same one every time.
    a.cmp(b)
}

/// The small letter for `letter`, as far as one character can say it.
fn small(letter: char) -> char {
    letter.to_lowercase().next().unwrap_or(letter)
}

/// Take the run of digits that `text` is at.
fn digits(text: &mut Peekable<Chars>) -> String {
    let mut run = String::new();
    while let Some(digit) = text.next_if(char::is_ascii_digit) {
        run.push(digit);
    }
    run
}

/// Compare two runs of digits as the numbers they spell, however long they are.
fn compare_numbers(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Something in a folder: another folder, or a music file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    /// Its name, as it is shown and put in order.
    pub name: String,
    pub folder: bool,
}

/// What is in `folder` that matters here: the folders, then the music files, each in the
/// order a person would put them in. Hidden ones are left out.
pub fn contents(folder: &Path) -> io::Result<Vec<Entry>> {
    read_folder(folder, &mut 0)
}

/// What [`contents`] gives. `looked_at` goes up by the number of names in the folder, wanted
/// or not.
fn read_folder(folder: &Path, looked_at: &mut usize) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder)? {
        // A name that cannot be read is one file lost, and no reason to lose the folder.
        let Ok(entry) = entry else {
            continue;
        };
        *looked_at += 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        // A link counts as what it leads to, and one that leads nowhere as nothing. Only a
        // link costs a second look at the disk.
        let folder = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => match fs::metadata(&path) {
                Ok(found) => found.is_dir(),
                Err(_) => continue,
            },
            Ok(kind) => kind.is_dir(),
            Err(_) => continue,
        };
        if folder || is_music(&path) {
            entries.push(Entry { path, name, folder });
        }
    }
    entries.sort_by(|a, b| {
        b.folder
            .cmp(&a.folder)
            .then_with(|| natural(&a.name, &b.name))
    });
    Ok(entries)
}

/// What a search for music came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The music files, in the order they are to play in.
    pub files: Vec<PathBuf>,
    /// The search was given up part of the way: there was too much to look through.
    pub cut_short: bool,
}

/// Find the music files in `folder` and in the folders in it, however deep. The files of a
/// folder come before those of the folders in it, and both are in the order a person would
/// put them in, so the songs of an album come out in the order of their numbers.
pub fn music_under(folder: &Path) -> Found {
    search(folder, SEARCH_LIMIT)
}

fn search(folder: &Path, limit: usize) -> Found {
    let mut found = Found::default();
    let (mut looked_at, mut been_in) = (0, HashSet::new());
    search_into(folder, &mut found, &mut looked_at, limit, &mut been_in);
    found
}

/// Add the music under `folder` to `found`. `been_in` holds the folders gone into so far: a
/// link can lead back to a folder above it, and following it again would never end.
fn search_into(
    folder: &Path,
    found: &mut Found,
    looked_at: &mut usize,
    limit: usize,
    been_in: &mut HashSet<(u64, u64)>,
) {
    // A folder is told from another by where it is on which disk, whatever path led to it.
    let Ok(place) = fs::metadata(folder).map(|found| (found.dev(), found.ino())) else {
        return;
    };
    if !been_in.insert(place) {
        return;
    }
    // A folder that may not be read has no music to give, and the search goes on without it.
    let Ok(entries) = read_folder(folder, looked_at) else {
        return;
    };
    let (folders, files): (Vec<Entry>, Vec<Entry>) =
        entries.into_iter().partition(|entry| entry.folder);
    found.files.extend(files.into_iter().map(|file| file.path));
    for inner in folders {
        if *looked_at >= limit {
            found.cut_short = true;
            return;
        }
        search_into(&inner.path, found, looked_at, limit, been_in);
    }
}

/// Why the thing at `path` cannot be taken for a file to play, going by what kind of thing
/// it is, if it cannot: it is not there, or may not be read, or is no file at all. Nothing
/// of what is in it is looked at for this.
pub fn file_trouble(path: &Path) -> Option<String> {
    let found = match fs::metadata(path) {
        Ok(found) => found,
        Err(e) => return Some(why_unread(&e)),
    };
    let kind = found.file_type();
    // Opening a pipe waits for somebody to write to it, and a device gives whatever it
    // gives for as long as it is read: neither is ever handed to a program to look into.
    let what = if kind.is_dir() {
        "it is a folder"
    } else if kind.is_fifo() {
        "it is a pipe, and no file"
    } else if kind.is_socket() {
        "it is a socket, and no file"
    } else if kind.is_char_device() || kind.is_block_device() {
        "it is a device, and no file"
    } else if !kind.is_file() {
        "it is no file"
    } else if found.len() == 0 {
        "it is empty"
    } else {
        // Whether a file may be read is found out by opening it: who may read it is more
        // than its own bits say.
        return File::open(path).err().map(|e| why_unread(&e));
    };
    Some(what.into())
}

/// Why something on disk could not be looked at, in a few words.
fn why_unread(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "there is no such file".into(),
        io::ErrorKind::PermissionDenied => "it may not be read".into(),
        _ => error.to_string(),
    }
}

/// What a thing stands for that was named to be played.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Named {
    /// A folder, which stands for the music in it.
    Folder(PathBuf),
    /// A playlist file, which stands for what it names.
    List(PathBuf),
    /// A file that is there and may be read. Whether it is media is still to be seen.
    File(PathBuf),
    /// A track on the net, or a list of them, at a site that is played from.
    Net(net::Address),
}

/// Tell what `named` stands for, as it was typed on the command line. A path comes out
/// whole, from the root down. What is turned away comes back as the reason why: an address,
/// and what is not there, may not be read, or is no file.
pub fn tell(named: &Path) -> Result<Named, String> {
    match named.to_str().and_then(net::address) {
        Some(Ok(address)) => {
            return match address.trouble() {
                Some(trouble) => Err(trouble),
                None => Ok(Named::Net(address)),
            };
        }
        Some(Err(reason)) => return Err(reason),
        None => {}
    }
    let path = match named.to_str().map(address) {
        Some(Some(Address::File(path))) => path,
        Some(Some(Address::Other(kind))) => return Err(address_trouble(kind)),
        _ => named.to_path_buf(),
    };
    // A whole path is a path to every program it is handed to. One that is not can be
    // read as something else: an option, or an address in a notation of the program's own.
    let path = path::absolute(&path).unwrap_or(path);
    if path.is_dir() {
        return Ok(Named::Folder(path));
    }
    match file_trouble(&path) {
        Some(trouble) => Err(trouble),
        None if is_list(&path) => Ok(Named::List(path)),
        None => Ok(Named::File(path)),
    }
}

/// What a text is that names something in the way of an address and not of a path.
#[derive(Debug, PartialEq, Eq)]
enum Address<'a> {
    /// A file on this machine, said the long way round: `file:///music/a.mp3`.
    File(PathBuf),
    /// Any other. This holds what kind it says it is: `http`, `rtsp`.
    Other(&'a str),
}

/// What kind of address `text` is, if it is one. An address says what kind it is, then
/// `://`. A colon alone makes none: `Re: Stacks.mp3` is the name of a file.
fn address(text: &str) -> Option<Address<'_>> {
    // A file can be said as `file:/music/a.mp3` too, with nothing where the machine goes.
    if let Some(rest) = text.strip_prefix("file:")
        && rest.starts_with('/')
    {
        let path = match rest.strip_prefix("//") {
            None => rest,
            Some(after) => {
                let (machine, path) = after.split_at(after.find('/').unwrap_or(after.len()));
                if !(machine.is_empty() || machine == "localhost") || path.is_empty() {
                    return Some(Address::Other("file"));
                }
                path
            }
        };
        return Some(Address::File(PathBuf::from(OsString::from_vec(unescaped(
            path,
        )))));
    }
    let (kind, _) = text.split_once("://")?;
    let mut letters = kind.chars();
    let named = letters.next()?.is_ascii_alphabetic()
        && letters.all(|letter| letter.is_ascii_alphanumeric() || "+-.".contains(letter));
    named.then_some(Address::Other(kind))
}

/// The bytes that `text` stands for where an address spells a byte as `%` and two digits
/// in base sixteen, as it has to spell a space. What is no such spelling is left as it is.
fn unescaped(text: &str) -> Vec<u8> {
    let digit = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let (bytes, mut out) = (text.as_bytes(), Vec::with_capacity(text.len()));
    let mut at = 0;
    while at < bytes.len() {
        let spelt = match bytes[at..] {
            [b'%', high, low, ..] => digit(high).zip(digit(low)),
            _ => None,
        };
        match spelt {
            Some((high, low)) => {
                out.push(high << 4 | low);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    out
}

/// Why an address of this kind is turned away. One of the web never gets this far: it is
/// read before this, as an address of a site that is known or of one that is not.
fn address_trouble(kind: &str) -> String {
    match kind.to_ascii_lowercase().as_str() {
        "file" => "it names a file on another machine".into(),
        kind => format!("{NAME} opens no address that begins with {kind}://"),
    }
}

/// What looks into a file that is to go into a playlist, and says why it has no sound to
/// play if it has none. Tests put something in its place that needs no files.
pub type Judge<'a> = dyn Fn(&Path) -> Option<String> + Sync + 'a;

/// What the things that were named came to.
#[derive(Debug, Default, PartialEq)]
pub struct Gathered {
    /// What there is to play, in order: files, each with its whole path, and tracks on
    /// the net, each as its address.
    pub tracks: Vec<PathBuf>,
    /// What there is to say about finding them: what was turned away and why, and what
    /// could not be read.
    pub said: Vec<String>,
    /// What the playlists among the things named say of the tracks on the net in them.
    pub known: Vec<Said>,
    /// The playlists on the net among the things named. What they hold has to be fetched,
    /// which takes a while: it is not among `tracks`.
    pub lists: Vec<net::Address>,
}

/// One of the things named, as far as a look at the disk tells what it comes to.
enum Part {
    /// These files, which need no further look: they are music by their names, or come
    /// from a folder or a playlist.
    Tracks(Vec<PathBuf>),
    /// This file, if a look into it finds sound. It goes by this name when it is refused.
    Look(PathBuf, String),
    /// Nothing: it is turned away, for this reason.
    Refused(String),
}

/// The files that the things named stand for, and what there is to say about finding
/// them. A folder stands for the music under it, a playlist for what it names, and a file
/// for itself. Every path comes out whole, from the root down.
///
/// What is not media is turned away here, each with its reason. A file whose name says that
/// it is music is let in as it is, and is looked into when its tags are read, as every
/// file of a folder is: there can be thousands. Any other file is looked into with
/// `judge` before it is let in, and so is found out before it is ever in a playlist.
pub fn expand(named: &[PathBuf], judge: &Judge<'_>) -> Gathered {
    let mut gathered = Gathered::default();
    let mut parts = Vec::with_capacity(named.len());
    for name in named {
        let shown = name.display().to_string();
        parts.push(match tell(name) {
            Err(reason) => Part::Refused(format!("{shown}: {reason}")),
            Ok(Named::File(path)) if is_music(&path) => Part::Tracks(vec![path]),
            Ok(Named::File(path)) => Part::Look(path, shown),
            Ok(Named::List(path)) => match read_list(&path) {
                Ok(read) => {
                    gathered.said.extend(left_out_note(read.left_out));
                    gathered.known.extend(read.known);
                    Part::Tracks(read.files)
                }
                Err(e) => Part::Refused(format!("{shown} could not be read: {e}")),
            },
            Ok(Named::Net(address)) => match address.kind {
                Kind::Track => Part::Tracks(vec![address.as_path()]),
                Kind::List => {
                    gathered.lists.push(address);
                    Part::Tracks(Vec::new())
                }
            },
            Ok(Named::Folder(path)) => {
                let found = music_under(&path);
                if found.files.is_empty() {
                    gathered
                        .said
                        .push(format!("there is no music in {}", path.display()));
                }
                if found.cut_short {
                    gathered.said.push(format!(
                        "{} holds too much to look through, and some of its music was left out",
                        path.display()
                    ));
                }
                Part::Tracks(found.files)
            }
        });
    }

    let looks: Vec<&Path> = parts
        .iter()
        .filter_map(|part| match part {
            Part::Look(path, _) => Some(path.as_path()),
            _ => None,
        })
        .collect();
    let mut verdicts = look_into(&looks, judge).into_iter();
    let mut refused = Vec::new();
    for part in parts {
        match part {
            Part::Tracks(files) => gathered.tracks.extend(files),
            Part::Refused(why) => refused.push(why),
            Part::Look(path, shown) => match verdicts.next().flatten() {
                Some(reason) => refused.push(format!("{shown}: {reason}")),
                None => gathered.tracks.push(path),
            },
        }
    }
    // What was turned away is said first: it is what was asked for and not done.
    let more = refused.len().saturating_sub(REFUSALS_NAMED);
    refused.truncate(REFUSALS_NAMED);
    if more > 0 {
        refused.push(format!("{more} more that are not media were turned away"));
    }
    gathered.said.splice(0..0, refused);
    gathered
}

/// What `judge` has against each of `files`, in their order. Several are looked into at a
/// time: a look takes `ffprobe` some hundredths of a second, and a hundred files of some
/// other kind than music can be named in one go.
fn look_into(files: &[&Path], judge: &Judge<'_>) -> Vec<Option<String>> {
    let cores = thread::available_parallelism().map_or(2, |cores| cores.get());
    let share = files.len().div_ceil(cores.min(LOOKS_AT_ONCE)).max(1);
    if files.len() <= 1 {
        return files.iter().map(|file| judge(file)).collect();
    }
    thread::scope(|scope| {
        let lookers: Vec<_> = files
            .chunks(share)
            .map(|some| {
                let looker = scope.spawn(move || some.iter().map(|file| judge(file)).collect());
                (some.len(), looker)
            })
            .collect();
        let verdicts = lookers.into_iter().flat_map(|(count, looker)| {
            // A look that fell over has nothing against its files. Their tags are still
            // to be read, and that finds out what there is to find.
            let found: Vec<_> = looker.join().unwrap_or_default();
            found.into_iter().chain(std::iter::repeat(None)).take(count)
        });
        verdicts.collect()
    })
}

/// What to say of the lines of a playlist that were left out, if any were.
pub fn left_out_note(left_out: usize) -> Option<String> {
    match left_out {
        0 => None,
        1 => Some("1 line that names nothing to play was left out".into()),
        lines => Some(format!(
            "{lines} lines that name nothing to play were left out"
        )),
    }
}

/// Where things are kept on this machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    /// The folder that saved playlists are kept in.
    pub playlists: Option<PathBuf>,
    /// The folder for what is remembered from one run to the next. It is no loss if it goes.
    pub state: Option<PathBuf>,
    /// The folder of whoever is at the keyboard.
    pub home: Option<PathBuf>,
}

impl Places {
    /// Where the environment says things go, the way most programs read it. What is to
    /// be kept goes under the folder named by `XDG_DATA_HOME` if that is set, else under
    /// `.local/share` in the home folder. What is only remembered goes under
    /// `XDG_STATE_HOME`, else `.local/state`. Either way in a folder for this program.
    pub fn from_env() -> Self {
        Self::from(
            env::var_os("HOME"),
            env::var_os("XDG_DATA_HOME"),
            env::var_os("XDG_STATE_HOME"),
        )
    }

    fn from(home: Option<OsString>, data: Option<OsString>, state: Option<OsString>) -> Self {
        // A path that does not start at the root is no use: it would mean a different
        // place every time the program is started somewhere else.
        let whole =
            |path: Option<OsString>| path.map(PathBuf::from).filter(|path| path.is_absolute());
        let home = whole(home);
        let data = whole(data).or_else(|| Some(home.as_ref()?.join(".local/share")));
        let state = whole(state).or_else(|| Some(home.as_ref()?.join(".local/state")));
        Self {
            playlists: data.map(|data| data.join(NAME).join("playlists")),
            state: state.map(|state| state.join(NAME)),
            home,
        }
    }

    /// The file that a playlist of this name is saved in, or would be.
    pub fn list_file(&self, name: &str) -> Option<PathBuf> {
        Some(self.playlists.as_ref()?.join(format!("{name}.{SAVED_AS}")))
    }

    /// The playlists that have been saved, in the order a person would put their names in.
    /// With no folder of them yet, there are none.
    pub fn saved(&self) -> io::Result<Vec<Saved>> {
        let Some(folder) = &self.playlists else {
            return Ok(Vec::new());
        };
        let entries = match fs::read_dir(folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut saved = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_stem()
                .map(|name| name.to_string_lossy().into_owned());
            match name {
                Some(name) if is_list(&path) && !name.starts_with('.') && path.is_file() => {
                    saved.push(Saved { name, path });
                }
                _ => {}
            }
        }
        saved.sort_by(|a, b| natural(&a.name, &b.name).then_with(|| a.path.cmp(&b.path)));
        Ok(saved)
    }

    /// The folder the browser was last in, if that was noted and the folder is still there.
    pub fn last_folder(&self) -> Option<PathBuf> {
        let noted = fs::read(self.state.as_ref()?.join(LAST_FOLDER)).ok()?;
        let noted = noted.strip_suffix(b"\n").unwrap_or(&noted);
        let folder = PathBuf::from(OsStr::from_bytes(noted));
        (folder.is_absolute() && folder.is_dir()).then_some(folder)
    }

    /// Note the folder the browser is in, for the next time.
    pub fn note_folder(&self, folder: &Path) -> io::Result<()> {
        let Some(state) = &self.state else {
            return Ok(());
        };
        fs::create_dir_all(state)?;
        let mut noted = folder.as_os_str().as_bytes().to_vec();
        noted.push(b'\n');
        fs::write(state.join(LAST_FOLDER), noted)
    }

    /// Where the browser starts: in the folder it was last in, else where music is most
    /// likely to be, else at home, else at the top of the disk.
    pub fn browse_from(&self) -> PathBuf {
        let music = self.home.as_ref().map(|home| home.join("Music"));
        self.last_folder()
            .or(music.filter(|music| music.is_dir()))
            .or(self.home.clone().filter(|home| home.is_dir()))
            .unwrap_or_else(|| PathBuf::from("/"))
    }

    /// `path` as it is shown: with `~` for the home folder at its start.
    pub fn shown(&self, path: &Path) -> String {
        match self
            .home
            .as_ref()
            .and_then(|home| path.strip_prefix(home).ok())
        {
            Some(inside) if inside.as_os_str().is_empty() => "~".into(),
            Some(inside) => format!("~/{}", inside.display()),
            None => path.display().to_string(),
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A folder of its own for a test. It is removed when the test is over.
    pub struct Scratch(PathBuf);

    impl Scratch {
        pub fn new() -> Self {
            static MADE: AtomicUsize = AtomicUsize::new(0);
            let name = format!(
                "edm-test-{}-{}",
                std::process::id(),
                MADE.fetch_add(1, Ordering::Relaxed)
            );
            let path = std::env::temp_dir().join(name);
            fs::create_dir_all(&path).expect("a folder for the test");
            Self(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }

        /// Make an empty file of this name, and the folders it is in. Returns its path.
        pub fn file(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().expect("a file is in a folder")).expect("a folder");
            fs::write(&path, b"").expect("a file");
            path
        }

        /// Make a file of this name with something in it, which is not media of any
        /// kind. Returns its path.
        pub fn written(&self, name: &str) -> PathBuf {
            let path = self.file(name);
            fs::write(&path, b"not media\n").expect("a file");
            path
        }

        /// Make a folder of this name. Returns its path.
        pub fn folder(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(&path).expect("a folder");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Scratch;
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::Mutex;

    /// The paths of `files` as they lie under `root`, for comparing with what was expected.
    fn under(root: &Path, files: &[PathBuf]) -> Vec<String> {
        files
            .iter()
            .map(|file| {
                let inside = file.strip_prefix(root).expect("a file under the folder");
                inside.to_string_lossy().into_owned()
            })
            .collect()
    }

    #[test]
    fn music_is_told_by_how_the_name_ends() {
        for name in [
            "a.mp3",
            "/m/104 Voodoo People.flac",
            "LOUD.MP3",
            "x.Ogg",
            "tune.xm",
            "a.b.opus",
        ] {
            assert!(is_music(Path::new(name)), "{name}");
        }
        for name in [
            "cover.jpg",
            "notes.txt",
            "mp3",
            "no-ending",
            ".mp3",
            "a.mp3.part",
            "video.mkv",
        ] {
            assert!(!is_music(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn names_are_put_in_the_order_a_person_would() {
        let mut names = vec![
            "10 tone",
            "2 tone",
            "1 tone",
            "Beta",
            "alpha",
            "track 9",
            "track 10",
            "track 09b",
            "02",
            "2",
            "002",
            "",
            "a",
        ];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(
            names,
            [
                "",
                "1 tone",
                "002",
                "02",
                "2",
                "2 tone",
                "10 tone",
                "a",
                "alpha",
                "Beta",
                "track 9",
                "track 09b",
                "track 10",
            ]
        );
    }

    #[test]
    fn numbers_of_any_length_compare_by_what_they_spell() {
        assert_eq!(natural("7", "007"), "7".cmp("007"));
        assert_eq!(natural("9", "10"), Ordering::Less);
        assert_eq!(natural("100", "99"), Ordering::Greater);
        // Longer than any number a machine counts with.
        let huge = "9".repeat(40);
        let huger = format!("1{}", "0".repeat(40));
        assert_eq!(natural(&huge, &huger), Ordering::Less);
        assert_eq!(natural("a1b2", "a1b10"), Ordering::Less);
        assert_eq!(natural("same", "same"), Ordering::Equal);
        assert_eq!(natural("Same", "same"), Ordering::Less);
    }

    #[test]
    fn a_folder_gives_its_music_in_order_with_what_is_deeper_after() {
        let scratch = Scratch::new();
        for name in [
            "album/cd2/201 Protection.flac",
            "album/cd1/102 Open Up.flac",
            "album/cd1/101 Halcyon.flac",
            "album/cd10/1001 Late.flac",
            "album/00 intro.mp3",
            "album/cover.jpg",
            "album/cd1/notes.txt",
            "album/.hidden/secret.mp3",
            "album/.hidden.mp3",
            "10 loose.ogg",
            "9 loose.ogg",
        ] {
            scratch.file(name);
        }
        scratch.folder("album/empty");
        let found = music_under(scratch.path());
        assert!(!found.cut_short);
        assert_eq!(
            under(scratch.path(), &found.files),
            [
                "9 loose.ogg",
                "10 loose.ogg",
                "album/00 intro.mp3",
                "album/cd1/101 Halcyon.flac",
                "album/cd1/102 Open Up.flac",
                "album/cd2/201 Protection.flac",
                "album/cd10/1001 Late.flac",
            ]
        );
    }

    #[test]
    fn a_folder_without_music_gives_nothing() {
        let scratch = Scratch::new();
        scratch.file("cover.jpg");
        scratch.folder("deeper/still");
        assert_eq!(music_under(scratch.path()), Found::default());
        assert_eq!(
            music_under(&scratch.path().join("not there")),
            Found::default()
        );
    }

    #[test]
    fn a_link_counts_as_what_it_leads_to_and_is_followed_once() {
        let scratch = Scratch::new();
        let real = scratch.file("real/1 song.mp3");
        scratch.folder("lib");
        // A link to a file, a link to a folder, a link back up, and one that leads nowhere.
        symlink(&real, scratch.path().join("lib/linked.mp3")).unwrap();
        symlink(
            scratch.path().join("real"),
            scratch.path().join("lib/album"),
        )
        .unwrap();
        symlink(scratch.path().join("lib"), scratch.path().join("lib/again")).unwrap();
        symlink(
            scratch.path().join("gone"),
            scratch.path().join("lib/dead.mp3"),
        )
        .unwrap();
        let found = music_under(&scratch.path().join("lib"));
        assert_eq!(
            under(scratch.path(), &found.files),
            ["lib/linked.mp3", "lib/album/1 song.mp3"]
        );
    }

    #[test]
    fn a_search_through_too_much_is_cut_short_and_says_so() {
        let scratch = Scratch::new();
        for folder in 0..6 {
            for song in 0..5 {
                scratch.file(&format!("{folder}/{song}.mp3"));
            }
        }
        let all = search(scratch.path(), 1000);
        assert_eq!(all.files.len(), 30);
        assert!(!all.cut_short);
        // Six names at the top and five in each folder: the limit falls in the third.
        let some = search(scratch.path(), 16);
        assert!(some.cut_short);
        assert_eq!(some.files.len(), 10);
        assert_eq!(under(scratch.path(), &some.files)[9], "1/4.mp3");
    }

    /// A look into a file that has nothing against any.
    fn all_is_sound(_: &Path) -> Option<String> {
        None
    }

    /// Nothing is known of what anything is called.
    fn untitled(_: &Path) -> Option<(String, Option<f64>)> {
        None
    }

    /// A look into a file that goes by its name: one with `sound` in it has sound.
    fn sound_by_name(path: &Path) -> Option<String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        (!name.contains("sound")).then(|| "it is not sound".into())
    }

    #[test]
    fn a_folder_on_the_command_line_stands_for_the_music_in_it() {
        let scratch = Scratch::new();
        let song = scratch.written("album/1.mp3");
        scratch.file("album/2.mp3");
        scratch.file("album/cover.jpg");
        let empty = scratch.folder("empty");
        let named = [scratch.path().join("album"), empty.clone(), song.clone()];
        let gathered = expand(&named, &all_is_sound);
        // The files of a folder are taken by their names, and nothing is read of them. A
        // file that is in the folder and is named as well is in the playlist twice.
        assert_eq!(
            under(scratch.path(), &gathered.tracks),
            ["album/1.mp3", "album/2.mp3", "album/1.mp3"]
        );
        assert_eq!(
            gathered.said,
            [format!("there is no music in {}", empty.display())]
        );
    }

    #[test]
    fn a_file_that_is_named_is_looked_into_unless_its_name_says_music() {
        let scratch = Scratch::new();
        let song = scratch.written("song.mp3");
        let film = scratch.written("film with sound.mkv");
        let cover = scratch.written("cover.jpg");
        let notes = scratch.written("notes.txt");
        let looked = Mutex::new(Vec::new());
        let judge = |path: &Path| {
            looked.lock().unwrap().push(path.to_path_buf());
            sound_by_name(path)
        };
        let named = [cover.clone(), song.clone(), notes.clone(), film.clone()];
        let gathered = expand(&named, &judge);
        // The song is music by its name, and the film by what is in it. The order they
        // were named in is kept.
        assert_eq!(gathered.tracks, [song.clone(), film.clone()]);
        // What is turned away is said, each with the reason and by the name it was given.
        assert_eq!(
            gathered.said,
            [
                format!("{}: it is not sound", cover.display()),
                format!("{}: it is not sound", notes.display()),
            ]
        );
        let mut looked = looked.into_inner().unwrap();
        looked.sort();
        let mut wanted = vec![cover, notes, film];
        wanted.sort();
        assert_eq!(looked, wanted, "the song was read, or a file was not");
    }

    #[test]
    fn what_is_not_there_or_is_no_file_is_turned_away_before_any_look() {
        let scratch = Scratch::new();
        let song = scratch.written("song.mp3");
        let empty = scratch.file("empty.mp3");
        let missing = scratch.path().join("missing.mp3");
        let never = |path: &Path| -> Option<String> { panic!("{} was read", path.display()) };
        let named = [
            missing.clone(),
            song.clone(),
            empty.clone(),
            PathBuf::from("https://radio.example/stream.mp3"),
            PathBuf::from("/dev/null"),
        ];
        let gathered = expand(&named, &never);
        assert_eq!(gathered.tracks, [song]);
        assert_eq!(
            gathered.said,
            [
                format!("{}: there is no such file", missing.display()),
                format!("{}: it is empty", empty.display()),
                "https://radio.example/stream.mp3: edm plays from YouTube, and from nowhere \
                 else on the net"
                    .to_string(),
                "/dev/null: it is a device, and no file".to_string(),
            ]
        );
        // With nothing but that named, nothing is left, and the reasons are.
        let gathered = expand(std::slice::from_ref(&missing), &never);
        assert_eq!(gathered.tracks, Vec::<PathBuf>::new());
        assert_eq!(gathered.said.len(), 1);
    }

    #[test]
    fn many_refusals_are_counted_and_not_all_said() {
        let scratch = Scratch::new();
        let named: Vec<PathBuf> = (0..40)
            .map(|n| scratch.written(&format!("{n:02} notes.txt")))
            .chain([scratch.written("the sound.bin")])
            .collect();
        let gathered = expand(&named, &sound_by_name);
        assert_eq!(under(scratch.path(), &gathered.tracks), ["the sound.bin"]);
        assert_eq!(gathered.said.len(), REFUSALS_NAMED + 1);
        // They are said in the order they were named in, whichever was looked into first.
        for (n, said) in gathered.said[..REFUSALS_NAMED].iter().enumerate() {
            assert!(
                said.ends_with(&format!("{n:02} notes.txt: it is not sound")),
                "{said}"
            );
        }
        assert_eq!(
            gathered.said[REFUSALS_NAMED],
            "28 more that are not media were turned away"
        );
    }

    #[test]
    fn looks_into_many_files_come_back_in_the_order_of_the_files() {
        let files: Vec<PathBuf> = (0..53).map(|n| PathBuf::from(format!("/m/{n}"))).collect();
        let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
        let judge = |path: &Path| {
            let number: u32 = path.file_name()?.to_str()?.parse().ok()?;
            (!number.is_multiple_of(3)).then(|| number.to_string())
        };
        let verdicts = look_into(&files, &judge);
        assert_eq!(verdicts.len(), 53);
        for (n, verdict) in verdicts.iter().enumerate() {
            let wanted = (!n.is_multiple_of(3)).then(|| n.to_string());
            assert_eq!(*verdict, wanted, "file {n}");
        }
        assert_eq!(look_into(&[], &judge), []);
        assert_eq!(look_into(&files[..1], &judge), [None]);
        // A look that falls over has nothing against the files it had still to look into.
        let falls = |path: &Path| -> Option<String> {
            assert!(!path.ends_with("7"), "this one falls over");
            Some("looked".into())
        };
        let verdicts = look_into(&files[..16], &falls);
        assert_eq!(verdicts.len(), 16);
        assert_eq!(verdicts[7], None);
    }

    #[test]
    fn what_kind_of_thing_a_path_leads_to_is_told_without_reading_it() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new();
        let song = scratch.written("song.mp3");
        assert_eq!(file_trouble(&song), None);
        assert_eq!(
            file_trouble(&scratch.path().join("gone.mp3")).as_deref(),
            Some("there is no such file")
        );
        assert_eq!(
            file_trouble(scratch.path()).as_deref(),
            Some("it is a folder")
        );
        assert_eq!(
            file_trouble(&scratch.file("empty.mp3")).as_deref(),
            Some("it is empty")
        );
        assert_eq!(
            file_trouble(Path::new("/dev/null")).as_deref(),
            Some("it is a device, and no file")
        );
        // A pipe that nobody writes to: opening it would wait for good.
        let pipe = scratch.path().join("pipe.mp3");
        let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
        // SAFETY: the name is a string that ends in a nought, and it is not kept.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(
            file_trouble(&pipe).as_deref(),
            Some("it is a pipe, and no file")
        );
        let socket = scratch.path().join("socket.mp3");
        let _listening = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert_eq!(
            file_trouble(&socket).as_deref(),
            Some("it is a socket, and no file")
        );
        // A link counts as what it leads to, and one that leads nowhere as nothing there.
        let link = scratch.path().join("link.mp3");
        symlink(&song, &link).unwrap();
        assert_eq!(file_trouble(&link), None);
        let dead = scratch.path().join("dead.mp3");
        symlink(scratch.path().join("gone.mp3"), &dead).unwrap();
        assert_eq!(
            file_trouble(&dead).as_deref(),
            Some("there is no such file")
        );
        // A file that may not be read. Whoever runs the system may read every file, so
        // there is nothing to see of this for them.
        let locked = scratch.written("locked.mp3");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&locked).is_err() {
            assert_eq!(file_trouble(&locked).as_deref(), Some("it may not be read"));
        }
    }

    #[test]
    fn what_is_named_is_told_for_a_folder_a_playlist_or_a_file() {
        let scratch = Scratch::new();
        let song = scratch.written("album/song.mp3");
        let list = scratch.written("lists/mix.m3u8");
        assert_eq!(
            tell(&scratch.path().join("album")),
            Ok(Named::Folder(scratch.path().join("album")))
        );
        assert_eq!(tell(&list), Ok(Named::List(list.clone())));
        assert_eq!(tell(&song), Ok(Named::File(song.clone())));
        // A playlist that is not there is nothing, and so is one with nothing in it.
        assert_eq!(
            tell(&scratch.path().join("gone.m3u8")),
            Err("there is no such file".into())
        );
        assert_eq!(tell(&scratch.file("empty.m3u8")), Err("it is empty".into()));
        // A file can be named the long way round, as an address of the machine itself.
        let spaced = scratch.written("album/two words.mp3");
        let address = format!("file://{}", spaced.display()).replace(' ', "%20");
        assert_eq!(tell(Path::new(&address)), Ok(Named::File(spaced)));
        assert_eq!(
            tell(Path::new("file://elsewhere/music/song.mp3")),
            Err("it names a file on another machine".into())
        );
    }

    #[test]
    fn an_address_that_is_named_is_told_for_what_it_leads_to() {
        // A video of YouTube, however its address is written.
        let video = net::address("https://www.youtube.com/watch?v=jNQXAC9IVRw")
            .unwrap()
            .unwrap();
        for written in [
            "https://www.youtube.com/watch?v=jNQXAC9IVRw",
            "https://youtu.be/jNQXAC9IVRw?si=abc",
            "youtu.be/jNQXAC9IVRw",
        ] {
            assert_eq!(
                tell(Path::new(written)),
                Ok(Named::Net(video.clone())),
                "{written}"
            );
        }
        // What is known and not played yet, and what is not known, each says so.
        for (written, why) in [
            (
                "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
                "edm does not play from Spotify yet",
            ),
            (
                "https://open.spotify.com/album/1DFixLWuPkv3KT3TnV35m3",
                "edm does not play from Spotify yet",
            ),
            (
                "https://www.youtube.com/@jawed",
                "it names neither a video nor a playlist of YouTube",
            ),
            (
                "https://example.com/song.mp3",
                "edm plays from YouTube, and from nowhere else on the net",
            ),
            (
                "rtsp://camera.example/1",
                "edm opens no address that begins with rtsp://",
            ),
            (
                "FTP://example.com/a.mp3",
                "edm opens no address that begins with ftp://",
            ),
        ] {
            assert_eq!(tell(Path::new(written)), Err(why.to_string()), "{written}");
        }
    }

    #[test]
    fn a_track_on_the_net_that_is_named_goes_into_the_playlist_as_its_address() {
        let scratch = Scratch::new();
        let song = scratch.written("song.mp3");
        let never = |path: &Path| -> Option<String> { panic!("{} was read", path.display()) };
        let named = [
            PathBuf::from("https://youtu.be/jNQXAC9IVRw?t=3"),
            song.clone(),
            PathBuf::from("spotify:track:4cOdK2wGLETKBW3PvgPWqT"),
            PathBuf::from("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=RDdQw4w9WgXcQ"),
        ];
        let gathered = expand(&named, &never);
        assert_eq!(
            gathered.tracks,
            [
                PathBuf::from("https://www.youtube.com/watch?v=jNQXAC9IVRw"),
                song,
                PathBuf::from("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            ]
        );
        assert_eq!(
            gathered.said,
            ["spotify:track:4cOdK2wGLETKBW3PvgPWqT: edm does not play from Spotify yet"]
        );
        assert!(gathered.lists.is_empty());
    }

    #[test]
    fn a_playlist_on_the_net_that_is_named_is_kept_apart_to_be_read_later() {
        let never = |path: &Path| -> Option<String> { panic!("{} was read", path.display()) };
        let list = "https://www.youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w";
        let named = [
            PathBuf::from("https://youtu.be/jNQXAC9IVRw"),
            PathBuf::from(format!("{list}&si=abc")),
            PathBuf::from("https://www.youtube.com/playlist?list=PLanother"),
        ];
        let gathered = expand(&named, &never);
        // What it holds is not known here, and nothing stands for it among the tracks.
        assert_eq!(
            gathered.tracks,
            [PathBuf::from("https://www.youtube.com/watch?v=jNQXAC9IVRw")]
        );
        let lists: Vec<&str> = gathered.lists.iter().map(net::Address::text).collect();
        assert_eq!(
            lists,
            [list, "https://www.youtube.com/playlist?list=PLanother"]
        );
        assert!(gathered.said.is_empty());
        // Named alone, it leaves nothing to play for now, and nothing said against it.
        let gathered = expand(&named[1..2], &never);
        assert!(gathered.tracks.is_empty() && gathered.said.is_empty());
        assert_eq!(gathered.lists.len(), 1);
    }

    #[test]
    fn a_path_that_is_named_comes_out_whole_whatever_it_looks_like() {
        // Names that a program could take for something other than a path: an option, and
        // addresses in the notations of ffmpeg. Whole, each is a path and nothing else.
        for odd in ["-i", "concat:a.mp3|b.mp3", "pipe:0", "Re: Stacks.mp3"] {
            match tell(Path::new(odd)) {
                Err(reason) => assert_eq!(reason, "there is no such file", "{odd}"),
                Ok(found) => panic!("{odd} was found: {found:?}"),
            }
        }
        let scratch = Scratch::new();
        let colon = scratch.written("Re: Stacks.mp3");
        assert_eq!(tell(&colon), Ok(Named::File(colon)));
    }

    #[test]
    fn an_address_says_what_kind_it_is_and_a_colon_alone_makes_none() {
        assert_eq!(
            address("https://example.com/a.mp3"),
            Some(Address::Other("https"))
        );
        assert_eq!(address("RTSP://camera/1"), Some(Address::Other("RTSP")));
        assert_eq!(
            address("x-odd+kind.2://there"),
            Some(Address::Other("x-odd+kind.2"))
        );
        for path in [
            "Re: Stacks.mp3",
            "/music/a.mp3",
            "a.mp3",
            "://nothing before it",
            "2pac://starts with a digit",
            "two words://x",
            "concat:a|b",
            "",
        ] {
            assert_eq!(address(path), None, "{path}");
        }
        let file = |path: &str| Some(Address::File(PathBuf::from(path)));
        assert_eq!(address("file:///music/a.mp3"), file("/music/a.mp3"));
        assert_eq!(address("file:/music/a.mp3"), file("/music/a.mp3"));
        assert_eq!(
            address("file://localhost/music/a.mp3"),
            file("/music/a.mp3")
        );
        assert_eq!(
            address("file:///music/caf%C3%A9%20au%20lait.mp3"),
            file("/music/café au lait.mp3")
        );
        assert_eq!(
            address("file://elsewhere/a.mp3"),
            Some(Address::Other("file"))
        );
        assert_eq!(address("file://"), Some(Address::Other("file")));
        // A file whose name begins that way, in the folder the program was started in.
        assert_eq!(address("file:notes.mp3"), None);
    }

    #[test]
    fn a_byte_that_an_address_spells_out_is_put_back() {
        assert_eq!(unescaped("a%20b"), b"a b");
        assert_eq!(unescaped("%2Fa%2f"), b"/a/");
        assert_eq!(unescaped("caf%E9"), b"caf\xE9");
        // What is no such spelling is left as it is.
        for plain in ["100%", "50%!", "%", "%4", "%zz", "a%2", "", "plain"] {
            assert_eq!(unescaped(plain), plain.as_bytes(), "{plain}");
        }
        assert_eq!(unescaped("%%41"), b"%A");
    }

    #[test]
    fn a_folder_lists_its_folders_first_and_then_its_music() {
        let scratch = Scratch::new();
        for name in ["b.mp3", "A.mp3", "zz/x.mp3", "cover.jpg", ".hidden.mp3"] {
            scratch.file(name);
        }
        scratch.folder("Albums");
        let entries = contents(scratch.path()).unwrap();
        let listed: Vec<(&str, bool)> = entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.folder))
            .collect();
        assert_eq!(
            listed,
            [
                ("Albums", true),
                ("zz", true),
                ("A.mp3", false),
                ("b.mp3", false)
            ]
        );
        assert_eq!(entries[2].path, scratch.path().join("A.mp3"));
        assert!(contents(&scratch.path().join("not there")).is_err());
    }

    fn places(home: &str, data: Option<&str>, state: Option<&str>) -> Places {
        Places::from(
            Some(home.into()),
            data.map(OsString::from),
            state.map(OsString::from),
        )
    }

    #[test]
    fn things_are_kept_where_the_environment_says() {
        let usual = places("/home/someone", None, None);
        assert_eq!(usual.home.as_deref(), Some(Path::new("/home/someone")));
        assert_eq!(
            usual.playlists.as_deref(),
            Some(Path::new("/home/someone/.local/share/edm/playlists"))
        );
        assert_eq!(
            usual.state.as_deref(),
            Some(Path::new("/home/someone/.local/state/edm"))
        );
        let moved = places("/home/someone", Some("/srv/data"), Some("/var/state"));
        assert_eq!(
            moved.playlists.as_deref(),
            Some(Path::new("/srv/data/edm/playlists"))
        );
        assert_eq!(moved.state.as_deref(), Some(Path::new("/var/state/edm")));
        // A path that does not start at the root is not taken.
        let odd = places("/home/someone", Some("data"), Some("state"));
        assert_eq!(odd, usual);
        assert_eq!(Places::from(None, None, None), Places::default());
        assert_eq!(
            Places::from(Some("here".into()), None, None),
            Places::default()
        );
        // Without a home folder, what the environment names outright still counts.
        let homeless = Places::from(None, Some("/srv/data".into()), None);
        assert_eq!(
            homeless.playlists.as_deref(),
            Some(Path::new("/srv/data/edm/playlists"))
        );
        assert_eq!(homeless.state, None);
    }

    #[test]
    fn a_playlist_is_told_by_how_the_name_ends() {
        assert!(is_list(Path::new("/lists/chill.m3u8")));
        assert!(is_list(Path::new("old.M3U")));
        assert!(!is_list(Path::new("song.mp3")));
        assert!(!is_list(Path::new("m3u8")));
        assert!(!is_list(Path::new("list.m3u8.bak")));
        // A playlist is not music, and music is not a playlist.
        assert!(!is_music(Path::new("chill.m3u8")));
    }

    #[test]
    fn a_playlist_is_a_path_to_a_line() {
        let text = "#EXTM3U\n\
                    #EXTINF:246,The Prodigy - Voodoo People\n\
                    /music/104 Voodoo People.flac\n\
                    \n\
                    album/01 relative.mp3\r\n\
                    ../other/up.ogg\n\
                    http://radio.example/stream.mp3\n\
                    file:///music/two%20words.mp3\n\
                    file://elsewhere/music/far.mp3\n\
                    Re: Stacks.mp3\n\
                    # a remark\n\
                    last without a line break.mp3";
        let read = parse_list(text.as_bytes(), Path::new("/lists"));
        assert_eq!(
            read.files,
            [
                PathBuf::from("/music/104 Voodoo People.flac"),
                PathBuf::from("/lists/album/01 relative.mp3"),
                PathBuf::from("/lists/../other/up.ogg"),
                // A file that another program wrote down as an address of this machine.
                PathBuf::from("/music/two words.mp3"),
                // A colon in the name of a file makes no address of it.
                PathBuf::from("/lists/Re: Stacks.mp3"),
                PathBuf::from("/lists/last without a line break.mp3"),
            ]
        );
        assert_eq!(read.left_out, 2);
        assert_eq!(read.known, []);
        assert_eq!(parse_list(b"", Path::new("/lists")), ListRead::default());
        assert_eq!(
            parse_list(b"\n\r\n#EXTM3U\n", Path::new("/lists")),
            ListRead::default()
        );
    }

    #[test]
    fn a_playlist_holds_tracks_on_the_net_with_what_they_are_called() {
        let text = "#EXTM3U\n\
                    #EXTINF:19,Me at the zoo\n\
                    https://www.youtube.com/watch?v=jNQXAC9IVRw\n\
                    #EXTINF:246,The Prodigy - Voodoo People\n\
                    /music/104 Voodoo People.flac\n\
                    https://youtu.be/dQw4w9WgXcQ?si=abc\n\
                    #EXTINF:-1 tvg-id=\"x\",A stream, with a comma\n\
                    # a remark between the two\n\
                    \n\
                    https://www.youtube.com/watch?v=rFZHOHl-L8A\n\
                    #EXTINF:5,Said of a playlist\n\
                    https://www.youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w\n\
                    #EXTINF:5,Said of Spotify\n\
                    spotify:track:4cOdK2wGLETKBW3PvgPWqT\n\
                    https://www.youtube.com/watch?v=aaaaaaaaaaa\n\
                    https://www.youtube.com/@jawed\n\
                    https://example.com/radio.mp3\n";
        let read = parse_list(text.as_bytes(), Path::new("/lists"));
        let zoo = PathBuf::from("https://www.youtube.com/watch?v=jNQXAC9IVRw");
        let live = PathBuf::from("https://www.youtube.com/watch?v=rFZHOHl-L8A");
        assert_eq!(
            read.files,
            [
                zoo.clone(),
                PathBuf::from("/music/104 Voodoo People.flac"),
                // Written the one way, however it was written in the file.
                PathBuf::from("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
                live.clone(),
                PathBuf::from("https://www.youtube.com/watch?v=aaaaaaaaaaa"),
            ]
        );
        // What is said of a file is not kept: the file says it better. What is said of
        // something that is left out is not said of what comes after it.
        assert_eq!(
            read.known,
            [
                (zoo, "Me at the zoo".to_string(), Some(19.0)),
                (live, "A stream, with a comma".to_string(), None),
            ]
        );
        // A playlist of the site, Spotify, a page that is nothing to play, another site.
        assert_eq!(read.left_out, 4);
    }

    #[test]
    fn what_a_line_says_of_the_next_is_read_and_anything_else_is_a_remark() {
        assert_eq!(
            said_of_next(b"#EXTINF:246,The Prodigy - Voodoo People"),
            Some(("The Prodigy - Voodoo People".into(), Some(246.0)))
        );
        assert_eq!(
            said_of_next(b"#EXTINF:-1,  no length  "),
            Some(("no length".into(), None))
        );
        assert_eq!(
            said_of_next(b"#EXTINF:0,nought"),
            Some(("nought".into(), None))
        );
        assert_eq!(
            said_of_next(b"#EXTINF:12.5 group=\"a\",with more"),
            Some(("with more".into(), Some(12.5)))
        );
        assert_eq!(
            said_of_next(b"#EXTINF:soon,odd length"),
            Some(("odd length".into(), None))
        );
        for remark in [
            &b"#EXTM3U"[..],
            b"# a remark",
            b"#EXTINF:246",
            b"#EXTINF:246,",
            b"#EXTINF:246,   ",
            b"#EXTINF:,title",
            b"#EXTINF:\xff,title",
            b"EXTINF:1,no hash",
        ] {
            assert_eq!(
                said_of_next(remark),
                None,
                "{}",
                String::from_utf8_lossy(remark)
            );
        }
    }

    #[test]
    fn a_track_on_the_net_is_written_with_what_it_is_called() {
        let files = [
            PathBuf::from("/m/a.mp3"),
            PathBuf::from("https://www.youtube.com/watch?v=jNQXAC9IVRw"),
            PathBuf::from("https://www.youtube.com/watch?v=rFZHOHl-L8A"),
            PathBuf::from("https://www.youtube.com/watch?v=aaaaaaaaaaa"),
        ];
        let titles = |path: &Path| match path.to_str()? {
            "/m/a.mp3" => Some(("A file".to_string(), Some(100.0))),
            zoo if zoo.ends_with("jNQXAC9IVRw") => Some(("Me at the zoo".to_string(), Some(19.4))),
            live if live.ends_with("rFZHOHl-L8A") => {
                Some(("lofi radio\nwith a line break".to_string(), None))
            }
            _ => None,
        };
        let (text, left_out) = list_text(&files, &titles);
        assert_eq!(left_out, 0);
        assert_eq!(
            String::from_utf8(text.clone()).unwrap(),
            "#EXTM3U\n\
             /m/a.mp3\n\
             #EXTINF:19,Me at the zoo\n\
             https://www.youtube.com/watch?v=jNQXAC9IVRw\n\
             #EXTINF:-1,lofi radio with a line break\n\
             https://www.youtube.com/watch?v=rFZHOHl-L8A\n\
             https://www.youtube.com/watch?v=aaaaaaaaaaa\n"
        );
        // And it reads back as it was written.
        let read = parse_list(&text, Path::new("/lists"));
        assert_eq!(read.files, files);
        assert_eq!(read.left_out, 0);
        assert_eq!(
            read.known,
            [
                (files[1].clone(), "Me at the zoo".to_string(), Some(19.0)),
                (
                    files[2].clone(),
                    "lofi radio with a line break".to_string(),
                    None
                ),
            ]
        );
    }

    #[test]
    fn a_playlist_may_start_with_a_mark_and_hold_names_in_any_encoding() {
        // The mark some programs start a UTF-8 file with, then a name that is not UTF-8.
        let text = b"\xEF\xBB\xBF/music/caf\xE9.mp3\n";
        let read = parse_list(text, Path::new("/lists"));
        assert_eq!(read.files.len(), 1);
        assert_eq!(
            read.files[0].as_os_str().as_bytes(),
            b"/music/caf\xE9.mp3",
            "the name was changed on the way in"
        );
        let (written, left_out) = list_text(&read.files, &untitled);
        assert_eq!(written, b"#EXTM3U\n/music/caf\xE9.mp3\n");
        assert_eq!(left_out, 0);
    }

    #[test]
    fn a_path_with_a_line_break_in_it_is_left_out_of_what_is_written() {
        let files = [
            PathBuf::from("/m/a.mp3"),
            PathBuf::from("/m/two\nlines.mp3"),
            PathBuf::from("/m/b.mp3"),
        ];
        let (text, left_out) = list_text(&files, &untitled);
        assert_eq!(text, b"#EXTM3U\n/m/a.mp3\n/m/b.mp3\n");
        assert_eq!(left_out, 1);
        assert_eq!(list_text(&[], &untitled), (b"#EXTM3U\n".to_vec(), 0));
    }

    #[test]
    fn a_playlist_that_is_written_reads_back_the_same() {
        let scratch = Scratch::new();
        let list = scratch.path().join("not/there/yet/chill.m3u8");
        let files = vec![
            PathBuf::from("/music/a song.mp3"),
            PathBuf::from("/music/# not a remark.mp3"),
            PathBuf::from("/music/a song.mp3"),
            PathBuf::from("/music/ spaces at both ends .ogg"),
        ];
        assert_eq!(write_list(&list, &files, &untitled).unwrap(), 0);
        let read = read_list(&list).unwrap();
        assert_eq!(read.files, files);
        assert_eq!(read.left_out, 0);

        // Written again, the new one takes the place of the old, and nothing else is left.
        assert_eq!(write_list(&list, &files[..1], &untitled).unwrap(), 0);
        assert_eq!(read_list(&list).unwrap().files, files[..1]);
        let folder = fs::read_dir(list.parent().unwrap()).unwrap();
        let left: Vec<_> = folder.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["chill.m3u8"]);
    }

    #[test]
    fn a_playlist_that_cannot_be_written_leaves_the_old_one_alone() {
        let scratch = Scratch::new();
        // A folder where the file should go: nothing can take its name.
        let list = scratch.folder("lists/chill.m3u8");
        assert!(write_list(&list, &[PathBuf::from("/m/a.mp3")], &untitled).is_err());
        assert!(list.is_dir());
        let folder = fs::read_dir(scratch.path().join("lists")).unwrap();
        assert_eq!(folder.count(), 1, "a half-written file was left behind");
        assert!(read_list(&scratch.path().join("lists/none.m3u8")).is_err());
    }

    #[test]
    fn a_path_in_a_playlist_starts_at_the_folder_of_the_playlist() {
        let scratch = Scratch::new();
        let list = scratch.file("lists/mix.m3u");
        fs::write(&list, "song.mp3\nsub/other.mp3\n").unwrap();
        let read = read_list(&list).unwrap();
        assert_eq!(
            read.files,
            [
                scratch.path().join("lists/song.mp3"),
                scratch.path().join("lists/sub/other.mp3")
            ]
        );
    }

    #[test]
    fn a_name_for_a_playlist_has_to_do_as_the_name_of_a_file() {
        for good in ["chill", "Late Night, vol. 2", "été", "a.b", "#1 (best)"] {
            assert_eq!(name_trouble(good), None, "{good}");
        }
        assert!(name_trouble("").unwrap().contains("needs a name"));
        assert!(name_trouble("a/b").unwrap().contains('/'));
        assert!(name_trouble("/").is_some());
        assert!(name_trouble(".hidden").unwrap().contains("dot"));
        assert!(name_trouble("..").is_some());
        assert!(name_trouble("two\nlines").is_some());
        assert!(
            name_trouble(&"x".repeat(NAME_LIMIT + 1))
                .unwrap()
                .contains("long")
        );
        assert_eq!(name_trouble(&"x".repeat(NAME_LIMIT)), None);
    }

    #[test]
    fn saved_playlists_are_listed_in_order_and_nothing_else_is() {
        let scratch = Scratch::new();
        let places = Places {
            playlists: Some(scratch.path().join("data/edm/playlists")),
            ..Places::default()
        };
        // Nothing has been saved yet: the folder is not even there.
        assert_eq!(places.saved().unwrap(), []);
        assert_eq!(
            places.list_file("chill"),
            Some(scratch.path().join("data/edm/playlists/chill.m3u8"))
        );
        for name in ["mix 10", "mix 2", "Chill", "old"] {
            write_list(&places.list_file(name).unwrap(), &[], &untitled).unwrap();
        }
        let folder = places.playlists.clone().unwrap();
        fs::rename(folder.join("old.m3u8"), folder.join("old.m3u")).unwrap();
        fs::write(folder.join("notes.txt"), "").unwrap();
        fs::write(folder.join(".hidden.m3u8"), "").unwrap();
        fs::create_dir(folder.join("folder.m3u8")).unwrap();
        let saved = places.saved().unwrap();
        let names: Vec<&str> = saved.iter().map(|saved| saved.name.as_str()).collect();
        assert_eq!(names, ["Chill", "mix 2", "mix 10", "old"]);
        assert_eq!(saved[3].path, folder.join("old.m3u"));
        // With nowhere to keep playlists, there are none and nowhere to save one.
        assert_eq!(Places::default().saved().unwrap(), []);
        assert_eq!(Places::default().list_file("chill"), None);
    }

    #[test]
    fn a_playlist_on_the_command_line_stands_for_the_files_in_it() {
        let scratch = Scratch::new();
        let list = scratch.file("lists/mix.m3u8");
        fs::write(&list, "/m/a.mp3\nhttp://radio.example/\nb.mp3\n").unwrap();
        let song = scratch.written("song.mp3");
        let gone = scratch.path().join("gone.m3u8");
        let gathered = expand(&[song.clone(), list, gone.clone()], &all_is_sound);
        // What a playlist names is taken as it stands there, whether it is there or not:
        // the disk it is on may only be away.
        assert_eq!(
            gathered.tracks,
            [
                song,
                PathBuf::from("/m/a.mp3"),
                scratch.path().join("lists/b.mp3"),
            ]
        );
        assert_eq!(
            gathered.said,
            [
                format!("{}: there is no such file", gone.display()),
                "1 line that names nothing to play was left out".to_string(),
            ]
        );
        assert_eq!(left_out_note(0), None);
        assert_eq!(
            left_out_note(3).as_deref(),
            Some("3 lines that name nothing to play were left out")
        );
    }

    #[test]
    fn the_folder_the_browser_was_in_is_remembered() {
        let scratch = Scratch::new();
        let places = Places {
            state: Some(scratch.path().join("state/edm")),
            home: Some(scratch.path().join("home")),
            playlists: None,
        };
        // Nothing is noted yet, and there is no home folder: the top of the disk it is.
        assert_eq!(places.last_folder(), None);
        assert_eq!(places.browse_from(), Path::new("/"));
        let home = scratch.folder("home");
        assert_eq!(places.browse_from(), home);
        let music = scratch.folder("home/Music");
        assert_eq!(places.browse_from(), music);

        let album = scratch.folder("home/Music/an album, with a comma");
        places.note_folder(&album).unwrap();
        assert_eq!(places.last_folder(), Some(album.clone()));
        assert_eq!(places.browse_from(), album);
        // A folder that has gone since is not gone back to.
        fs::remove_dir(&album).unwrap();
        assert_eq!(places.last_folder(), None);
        assert_eq!(places.browse_from(), music);
    }

    #[test]
    fn with_nowhere_to_keep_it_nothing_is_remembered_and_nothing_fails() {
        let places = Places::default();
        places.note_folder(Path::new("/tmp")).unwrap();
        assert_eq!(places.last_folder(), None);
        assert_eq!(places.browse_from(), Path::new("/"));
    }

    #[test]
    fn a_path_under_home_is_shown_short() {
        let places = places("/home/someone", None, None);
        assert_eq!(places.shown(Path::new("/home/someone")), "~");
        assert_eq!(
            places.shown(Path::new("/home/someone/Music/album")),
            "~/Music/album"
        );
        assert_eq!(
            places.shown(Path::new("/home/someone else")),
            "/home/someone else"
        );
        assert_eq!(places.shown(Path::new("/mnt/music")), "/mnt/music");
        assert_eq!(Places::default().shown(Path::new("/mnt")), "/mnt");
    }

    #[test]
    fn every_path_comes_out_whole() {
        // The tests are run in the folder of the program's source.
        let gathered = expand(&[PathBuf::from("src/main.rs")], &all_is_sound);
        assert!(gathered.tracks[0].is_absolute(), "{gathered:?}");
        assert!(gathered.tracks[0].ends_with("src/main.rs"));
        assert!(gathered.said.is_empty());
        assert_eq!(expand(&[], &all_is_sound), Gathered::default());
    }
}
