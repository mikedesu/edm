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

/// Whether the file at `path` is music, going by its name.
pub fn is_music(path: &Path) -> bool {
    path.extension()
        .and_then(|ending| ending.to_str())
        .is_some_and(|ending| MUSIC.iter().any(|music| ending.eq_ignore_ascii_case(music)))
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

/// Where things are kept on this machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    /// The folder for what is remembered from one run to the next. It is no loss if it goes.
    pub state: Option<PathBuf>,
    /// The folder of whoever is at the keyboard.
    pub home: Option<PathBuf>,
}

impl Places {
    /// Where the environment says things go, the way most programs read it: a folder
    /// named by `XDG_STATE_HOME` if that is set, else `.local/state` under the home folder,
    /// with a folder for this program in it.
    pub fn from_env() -> Self {
        Self::from(env::var_os("HOME"), env::var_os("XDG_STATE_HOME"))
    }

    fn from(home: Option<OsString>, state: Option<OsString>) -> Self {
        // A path that does not start at the root is no use: it would mean a different
        // place every time the program is started somewhere else.
        let whole =
            |path: Option<OsString>| path.map(PathBuf::from).filter(|path| path.is_absolute());
        let home = whole(home);
        let state = whole(state).or_else(|| Some(home.as_ref()?.join(".local/state")));
        Self {
            state: state.map(|state| state.join("demors")),
            home,
        }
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

    fn places(home: &str, state: Option<&str>) -> Places {
        Places::from(Some(home.into()), state.map(OsString::from))
    }

    #[test]
    fn what_is_remembered_goes_where_the_environment_says() {
        let usual = places("/home/someone", None);
        assert_eq!(usual.home.as_deref(), Some(Path::new("/home/someone")));
        assert_eq!(
            usual.state.as_deref(),
            Some(Path::new("/home/someone/.local/state/demors"))
        );
        let moved = places("/home/someone", Some("/var/state"));
        assert_eq!(moved.state.as_deref(), Some(Path::new("/var/state/demors")));
        // A path that does not start at the root is not taken.
        let odd = places("/home/someone", Some("state"));
        assert_eq!(odd.state, usual.state);
        assert_eq!(Places::from(None, None), Places::default());
        assert_eq!(Places::from(Some("here".into()), None), Places::default());
    }

    #[test]
    fn the_folder_the_browser_was_in_is_remembered() {
        let scratch = Scratch::new();
        let places = Places {
            state: Some(scratch.path().join("state/demors")),
            home: Some(scratch.path().join("home")),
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
        let places = places("/home/someone", None);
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
