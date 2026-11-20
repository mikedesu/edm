//! Music as it lies on disk: which files are music, what a folder holds, and the order to
//! put it in.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::iter::Peekable;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{self, Path, PathBuf};
use std::str::Chars;

/// How the names of files end that are taken for music when a folder is looked through:
/// sound in the usual formats, tracker modules, and the music of old games. A file that is
/// named outright is played whatever it is called.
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
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ListRead {
    /// The files it names, in order, each with its whole path.
    pub files: Vec<PathBuf>,
    /// How many lines name something that is not a file, such as a station on the net.
    /// Those are left out.
    pub left_out: usize,
}

/// Read the playlist file at `path`.
pub fn read_list(path: &Path) -> io::Result<ListRead> {
    let text = fs::read(path)?;
    let whole = path::absolute(path)?;
    Ok(parse_list(&text, whole.parent().unwrap_or(Path::new("/"))))
}

/// Read the text of a playlist that lies in `folder`: a path to a line, where a path that
/// does not start at the root starts at the folder of the playlist. Empty lines and lines
/// that start with `#` say nothing about files.
fn parse_list(text: &[u8], folder: &Path) -> ListRead {
    let mut read = ListRead::default();
    // Some programs put a mark at the very start of a file to say that it is UTF-8.
    let text = text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(text);
    for line in text.split(|&byte| byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        // A line like `http://…` is an address, and no path however it is read.
        if line.windows(3).any(|part| part == b"://") {
            read.left_out += 1;
            continue;
        }
        read.files.push(folder.join(OsStr::from_bytes(line)));
    }
    read
}

/// The text of a playlist of `files`, and how many of them had to be left out: a path with
/// a line break in it cannot be written a path to a line.
fn list_text(files: &[PathBuf]) -> (Vec<u8>, usize) {
    let mut text = format!("{LIST_HEADER}\n").into_bytes();
    let mut left_out = 0;
    for file in files {
        let path = file.as_os_str().as_bytes();
        if path.contains(&b'\n') || path.contains(&b'\r') {
            left_out += 1;
            continue;
        }
        text.extend_from_slice(path);
        text.push(b'\n');
    }
    (text, left_out)
}

/// Write a playlist of `files` to `path`, in place of what is there. Returns how many of
/// the files had to be left out. The new file is written whole beside the old one and then
/// takes its name, so that a failure half way leaves the old one as it was.
pub fn write_list(path: &Path, files: &[PathBuf]) -> io::Result<usize> {
    let (text, left_out) = list_text(files);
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

/// The files that the paths named on the command line stand for, and what there is to say
/// about finding them. A folder stands for the music under it, and anything else for itself.
/// Every path comes out whole, from the root down.
pub fn expand(named: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let (mut files, mut said) = (Vec::new(), Vec::new());
    for path in named {
        let path = path::absolute(path).unwrap_or_else(|_| path.clone());
        if is_list(&path) && path.is_file() {
            match read_list(&path) {
                Ok(read) => {
                    said.extend(left_out_note(read.left_out));
                    files.extend(read.files);
                }
                Err(e) => said.push(format!("{} could not be read: {e}", path.display())),
            }
            continue;
        }
        if !path.is_dir() {
            files.push(path);
            continue;
        }
        let found = music_under(&path);
        if found.files.is_empty() {
            said.push(format!("there is no music in {}", path.display()));
        }
        if found.cut_short {
            said.push(format!(
                "{} holds too much to look through, and some of its music was left out",
                path.display()
            ));
        }
        files.extend(found.files);
    }
    (files, said)
}

/// What to say of the lines of a playlist that were left out, if any were.
pub fn left_out_note(left_out: usize) -> Option<String> {
    match left_out {
        0 => None,
        1 => Some("1 line that names no file was left out".into()),
        lines => Some(format!("{lines} lines that name no file were left out")),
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
            playlists: data.map(|data| data.join("demors/playlists")),
            state: state.map(|state| state.join("demors")),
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
                "demors-test-{}-{}",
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

    #[test]
    fn a_folder_on_the_command_line_stands_for_the_music_in_it() {
        let scratch = Scratch::new();
        let song = scratch.file("album/1.mp3");
        scratch.file("album/2.mp3");
        let cover = scratch.file("album/cover.jpg");
        let empty = scratch.folder("empty");
        let named = [
            cover.clone(),
            scratch.path().join("album"),
            empty.clone(),
            scratch.path().join("missing.mp3"),
            song.clone(),
        ];
        let (files, said) = expand(&named);
        // A file named outright is taken as it is, music by its name or not, there or not.
        assert_eq!(
            under(scratch.path(), &files),
            [
                "album/cover.jpg",
                "album/1.mp3",
                "album/2.mp3",
                "missing.mp3",
                "album/1.mp3"
            ]
        );
        assert_eq!(said, [format!("there is no music in {}", empty.display())]);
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
            Some(Path::new("/home/someone/.local/share/demors/playlists"))
        );
        assert_eq!(
            usual.state.as_deref(),
            Some(Path::new("/home/someone/.local/state/demors"))
        );
        let moved = places("/home/someone", Some("/srv/data"), Some("/var/state"));
        assert_eq!(
            moved.playlists.as_deref(),
            Some(Path::new("/srv/data/demors/playlists"))
        );
        assert_eq!(moved.state.as_deref(), Some(Path::new("/var/state/demors")));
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
            Some(Path::new("/srv/data/demors/playlists"))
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
                    # a remark\n\
                    last without a line break.mp3";
        let read = parse_list(text.as_bytes(), Path::new("/lists"));
        assert_eq!(
            read.files,
            [
                PathBuf::from("/music/104 Voodoo People.flac"),
                PathBuf::from("/lists/album/01 relative.mp3"),
                PathBuf::from("/lists/../other/up.ogg"),
                PathBuf::from("/lists/last without a line break.mp3"),
            ]
        );
        assert_eq!(read.left_out, 1);
        assert_eq!(parse_list(b"", Path::new("/lists")), ListRead::default());
        assert_eq!(
            parse_list(b"\n\r\n#EXTM3U\n", Path::new("/lists")),
            ListRead::default()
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
        let (written, left_out) = list_text(&read.files);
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
        let (text, left_out) = list_text(&files);
        assert_eq!(text, b"#EXTM3U\n/m/a.mp3\n/m/b.mp3\n");
        assert_eq!(left_out, 1);
        assert_eq!(list_text(&[]), (b"#EXTM3U\n".to_vec(), 0));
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
        assert_eq!(write_list(&list, &files).unwrap(), 0);
        let read = read_list(&list).unwrap();
        assert_eq!(read.files, files);
        assert_eq!(read.left_out, 0);

        // Written again, the new one takes the place of the old, and nothing else is left.
        assert_eq!(write_list(&list, &files[..1]).unwrap(), 0);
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
        assert!(write_list(&list, &[PathBuf::from("/m/a.mp3")]).is_err());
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
            playlists: Some(scratch.path().join("data/demors/playlists")),
            ..Places::default()
        };
        // Nothing has been saved yet: the folder is not even there.
        assert_eq!(places.saved().unwrap(), []);
        assert_eq!(
            places.list_file("chill"),
            Some(scratch.path().join("data/demors/playlists/chill.m3u8"))
        );
        for name in ["mix 10", "mix 2", "Chill", "old"] {
            write_list(&places.list_file(name).unwrap(), &[]).unwrap();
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
        let song = scratch.file("song.mp3");
        let (files, said) = expand(&[song.clone(), list, scratch.path().join("gone.m3u8")]);
        assert_eq!(
            files,
            [
                song,
                PathBuf::from("/m/a.mp3"),
                scratch.path().join("lists/b.mp3"),
                // A playlist that is not there is taken for a file, and fails as one.
                scratch.path().join("gone.m3u8"),
            ]
        );
        assert_eq!(said, ["1 line that names no file was left out"]);
        assert_eq!(left_out_note(0), None);
        assert_eq!(
            left_out_note(3).as_deref(),
            Some("3 lines that name no file were left out")
        );
    }

    #[test]
    fn the_folder_the_browser_was_in_is_remembered() {
        let scratch = Scratch::new();
        let places = Places {
            state: Some(scratch.path().join("state/demors")),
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
        let (files, said) = expand(&[PathBuf::from("some/song.mp3")]);
        assert!(files[0].is_absolute(), "{files:?}");
        assert!(files[0].ends_with("some/song.mp3"));
        assert!(said.is_empty());
        assert_eq!(expand(&[]), (Vec::new(), Vec::new()));
    }
}
