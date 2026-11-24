//! What the files of a playlist are called and how long they are, read from their tags.
//!
//! Reading the tags of a file takes `ffprobe` some hundredths of a second, and a playlist can
//! hold thousands of files. So they are read on threads of their own, the files on screen
//! first, and a file goes by its name until its tags are in.
//!
//! A track on the net has no tags to read. What it is called and how long it is has to be
//! asked of the site it is at, which takes seconds for each. So only those on screen are
//! asked about, and the one that plays next: a list of them can be hundreds long.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use crate::library;
use crate::media;
use crate::net::{self, Net};

/// Threads that read tags. Two get through a long playlist in half the time of one, and leave
/// the rest of the machine to the sound and the picture.
const READERS: usize = 2;

/// What reading a file came to.
#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    /// There is sound in it. The title is from its tags, if it has them, and the length, in
    /// seconds, is there if the file states it.
    Sound {
        title: Option<String>,
        duration: Option<f64>,
    },
    /// It cannot be played. This holds why.
    Bad(String),
}

/// What reads a file. Tests put something in its place that needs no files.
pub(crate) type Read = Arc<dyn Fn(&Path) -> Tag + Send + Sync>;

/// The files waiting to be read.
#[derive(Default)]
struct Wanted {
    /// The file that plays next, which goes before all others: with its tags in, it can
    /// follow the file that is playing without a gap.
    next: Option<PathBuf>,
    /// Those on screen, which go first of the rest.
    first: VecDeque<PathBuf>,
    later: VecDeque<PathBuf>,
    /// Every file a reader has begun on. A file can be asked for many times over, and is read
    /// once.
    begun: HashSet<PathBuf>,
    /// Nobody wants any more read.
    closed: bool,
}

#[derive(Default)]
struct Queue {
    wanted: Mutex<Wanted>,
    /// Signalled when there is more to read, and when there will be no more.
    more: Condvar,
}

impl Queue {
    /// A reader that panics leaves nothing half-done in the queue, so the others go on.
    fn lock(&self) -> MutexGuard<'_, Wanted> {
        self.wanted.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The tags of every file read so far, and the readers that fetch more.
pub struct Tags {
    known: HashMap<PathBuf, Tag>,
    queue: Arc<Queue>,
    answers: Receiver<(PathBuf, Tag)>,
    read: Read,
    /// What was last asked to be read first, to tell when that changes.
    on_screen: Vec<PathBuf>,
    /// The file that was last asked for as the one that plays next.
    coming: Option<PathBuf>,
}

impl Tags {
    /// Start the readers. They stop when this value is dropped. What is on the net is
    /// asked of `net`.
    pub fn new(net: Arc<Net>) -> Self {
        Self::reading_with(Arc::new(move |path| read(&net, path)), READERS)
    }

    /// Start `readers` threads that read files with `read`.
    pub(crate) fn reading_with(read: Read, readers: usize) -> Self {
        let queue = Arc::new(Queue::default());
        let (sender, answers) = mpsc::channel();
        for _ in 0..readers {
            let (queue, sender, read) = (Arc::clone(&queue), sender.clone(), Arc::clone(&read));
            thread::spawn(move || work(&queue, &sender, &*read));
        }
        Self {
            known: HashMap::new(),
            queue,
            answers,
            read,
            on_screen: Vec::new(),
            coming: None,
        }
    }

    /// What is known of `path` so far.
    pub fn get(&self, path: &Path) -> Option<&Tag> {
        self.known.get(path)
    }

    /// What is known of `path`, read here and now if nothing is yet. That can take a moment.
    pub fn get_now(&mut self, path: &Path) -> &Tag {
        if !self.known.contains_key(path) {
            let tag = (self.read)(path);
            self.known.insert(path.to_path_buf(), tag);
        }
        &self.known[path]
    }

    /// Note that `path` turned out not to play, whatever its tags said.
    pub fn set_bad(&mut self, path: &Path, reason: String) {
        self.known.insert(path.to_path_buf(), Tag::Bad(reason));
    }

    /// Note what `path` turned out to be when it was played, whatever was known of it.
    pub fn set(&mut self, path: &Path, tag: Tag) {
        self.known.insert(path.to_path_buf(), tag);
    }

    /// Note what a list said of `path` when it named it, until more is known: nothing is
    /// read or asked while this stands.
    pub fn seed(&mut self, path: &Path, tag: Tag) {
        self.known.entry(path.to_path_buf()).or_insert(tag);
    }

    /// Forget what is known of `path`, so that it is read anew the next time it is wanted.
    pub fn forget(&mut self, path: &Path) {
        if self.known.remove(path).is_none() {
            return;
        }
        self.queue.lock().begun.remove(path);
        // What was asked for last is to be asked for again, if this was it.
        self.on_screen.clear();
        if self.coming.as_deref() == Some(path) {
            self.coming = None;
        }
    }

    /// What the file is called on screen: its title once its tags are read and if it has one,
    /// else its name without the folder and the extension.
    pub fn title<'a>(&'a self, path: &'a Path) -> Cow<'a, str> {
        match self.known.get(path) {
            Some(Tag::Sound {
                title: Some(title), ..
            }) => Cow::Borrowed(title),
            _ => name(path),
        }
    }

    /// The length of the file in seconds, if that is known.
    pub fn duration(&self, path: &Path) -> Option<f64> {
        match self.known.get(path) {
            Some(Tag::Sound { duration, .. }) => *duration,
            _ => None,
        }
    }

    /// Why the file cannot be played, if it is known that it cannot.
    pub fn bad(&self, path: &Path) -> Option<&str> {
        match self.known.get(path) {
            Some(Tag::Bad(reason)) => Some(reason),
            _ => None,
        }
    }

    /// Have these files read some time, after those asked for before. What is on the net
    /// is left out: it is asked about when it comes on screen, or is about to play.
    pub fn want<'a>(&mut self, paths: impl IntoIterator<Item = &'a Path>) {
        let unread: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !self.known.contains_key(*path) && !net::is_address(path))
            .map(Path::to_path_buf)
            .collect();
        if unread.is_empty() {
            return;
        }
        self.queue.lock().later.extend(unread);
        self.queue.more.notify_all();
    }

    /// Have these files read before any other: they are on screen. They take the place of
    /// the files that were asked for this way before.
    pub fn want_first<'a>(&mut self, paths: impl IntoIterator<Item = &'a Path>) {
        let unread: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !self.known.contains_key(*path))
            .map(Path::to_path_buf)
            .collect();
        // This is called for every picture of the playlist, and nearly always with nothing
        // new to say.
        if unread == self.on_screen {
            return;
        }
        self.queue.lock().first = unread.iter().cloned().collect();
        self.queue.more.notify_all();
        self.on_screen = unread;
    }

    /// Have this file read before any other: it is the one that plays next. This is asked
    /// every time round the player's loop, and nearly always for the same file as before.
    pub fn want_next(&mut self, path: &Path) {
        if self.coming.as_deref() == Some(path) || self.known.contains_key(path) {
            return;
        }
        self.queue.lock().next = Some(path.to_path_buf());
        self.queue.more.notify_all();
        self.coming = Some(path.to_path_buf());
    }

    /// The file that was last asked for as the one that plays next.
    #[cfg(test)]
    pub(crate) fn asked_next(&self) -> Option<&Path> {
        self.coming.as_deref()
    }

    /// Take in what the readers have read since the last time. Returns whether there was
    /// anything.
    pub fn collect(&mut self) -> bool {
        let mut any = false;
        while let Ok((path, tag)) = self.answers.try_recv() {
            // What was found out by playing the file counts for more than its tags.
            self.known.entry(path).or_insert(tag);
            any = true;
        }
        any
    }
}

impl Drop for Tags {
    fn drop(&mut self) {
        // The readers are left to finish the file they are on, and are not waited for: a file
        // on a disk that has stopped answering must not keep the program from ending.
        self.queue.lock().closed = true;
        self.queue.more.notify_all();
    }
}

/// Read the files in `queue` one after another, until there will be no more or nobody is
/// listening for the answers.
fn work(queue: &Queue, answers: &Sender<(PathBuf, Tag)>, read: &dyn Fn(&Path) -> Tag) {
    loop {
        let path = {
            let mut wanted = queue.lock();
            loop {
                if wanted.closed {
                    return;
                }
                let next = wanted
                    .next
                    .take()
                    .or_else(|| wanted.first.pop_front())
                    .or_else(|| wanted.later.pop_front());
                match next {
                    Some(path) if wanted.begun.insert(path.clone()) => break path,
                    // Another reader has it, or has had it.
                    Some(_) => {}
                    None => {
                        wanted = queue
                            .more
                            .wait(wanted)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                }
            }
        };
        let tag = read(&path);
        if answers.send((path, tag)).is_err() {
            return;
        }
    }
}

/// Read the tags of the file at `path`, and tell whether it can be played at all. For a
/// track on the net, `net` is asked what it is.
fn read(net: &Net, path: &Path) -> Tag {
    if net::is_address(path) {
        let asked = net::address_of(path)
            .ok_or_else(|| "it is no address of anything to play".to_string())
            .and_then(|address| net.facts(&address));
        return match asked {
            Ok(facts) => Tag::Sound {
                title: facts.title,
                duration: facts.duration,
            },
            Err(reason) => Tag::Bad(reason),
        };
    }
    // A file that is not there is found out without starting a program to look for it: an
    // old playlist can name hundreds. And what is no file is never handed to one: a pipe
    // would keep it waiting for good.
    if let Some(trouble) = library::file_trouble(path) {
        return Tag::Bad(trouble);
    }
    match media::probe_sound(path) {
        Ok(info) => match info.no_sound() {
            Some(reason) => Tag::Bad(reason.into()),
            None => Tag::Sound {
                title: info.title,
                duration: info.duration,
            },
        },
        Err(e) => Tag::Bad(e.to_string()),
    }
}

/// What a file is called while its title is not known: its name without the folder and
/// the extension. A track on the net goes by its address, without the part that every
/// address has.
pub fn name(path: &Path) -> Cow<'_, str> {
    match net::address_of(path) {
        Some(address) => Cow::Owned(address.short().to_string()),
        None => stem(path),
    }
}

/// The name of a file without its folder and extension.
pub fn stem(path: &Path) -> Cow<'_, str> {
    path.file_stem()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    /// Tags that come from the name of the file: `/a/b.mp3` is called `b!` and is as many
    /// seconds long as its name has letters. A file named `bad` cannot be played.
    fn made_up(path: &Path) -> Tag {
        let name = stem(path).into_owned();
        if name == "bad" {
            return Tag::Bad("it is bad".into());
        }
        Tag::Sound {
            duration: Some(name.len() as f64),
            title: Some(format!("{name}!")),
        }
    }

    /// Take in answers until `done` says there are enough, or give up after a while.
    fn collect_until(tags: &mut Tags, done: impl Fn(&Tags) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(tags) {
            assert!(Instant::now() < deadline, "the readers never answered");
            tags.collect();
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_file_goes_by_its_name_until_its_tags_are_read() {
        let mut tags = Tags::reading_with(Arc::new(made_up), 2);
        let (song, bad) = (Path::new("/m/song.flac"), Path::new("/m/bad.mp3"));
        assert_eq!(tags.get(song), None);
        assert_eq!(tags.title(song), "song");
        assert_eq!(tags.duration(song), None);
        assert_eq!(tags.bad(bad), None);

        tags.want([song, bad]);
        collect_until(&mut tags, |tags| {
            tags.get(song).is_some() && tags.get(bad).is_some()
        });
        assert_eq!(tags.title(song), "song!");
        assert_eq!(tags.duration(song), Some(4.0));
        assert_eq!(tags.bad(song), None);
        // A file that cannot be played keeps its name, and says why.
        assert_eq!(tags.title(bad), "bad");
        assert_eq!(tags.duration(bad), None);
        assert_eq!(tags.bad(bad), Some("it is bad"));
    }

    #[test]
    fn nothing_is_reported_when_nothing_was_read() {
        let mut tags = Tags::reading_with(Arc::new(made_up), 1);
        assert!(!tags.collect());
        tags.want([Path::new("/m/a.mp3")]);
        collect_until(&mut tags, |tags| tags.get(Path::new("/m/a.mp3")).is_some());
        assert!(!tags.collect(), "the same answer twice");
    }

    #[test]
    fn a_file_can_be_read_at_once_when_it_is_needed() {
        // No readers at all: nothing arrives unless it is fetched.
        let mut tags = Tags::reading_with(Arc::new(made_up), 0);
        let song = Path::new("/m/now.ogg");
        assert_eq!(
            tags.get_now(song),
            &Tag::Sound {
                title: Some("now!".into()),
                duration: Some(3.0)
            }
        );
        assert_eq!(tags.title(song), "now!");
        assert_eq!(
            tags.get_now(Path::new("/m/bad.ogg")),
            &Tag::Bad("it is bad".into())
        );
    }

    #[test]
    fn what_playing_a_file_showed_outlasts_its_tags() {
        let mut tags = Tags::reading_with(Arc::new(made_up), 1);
        let song = Path::new("/m/liar.mp3");
        tags.set_bad(song, "ffmpeg found no sound to decode".into());
        // Asked for or not, a file that is known already is not read again.
        tags.want([song]);
        tags.want_first([song]);
        tags.want([Path::new("/m/after.mp3")]);
        collect_until(&mut tags, |tags| {
            tags.get(Path::new("/m/after.mp3")).is_some()
        });
        assert_eq!(tags.bad(song), Some("ffmpeg found no sound to decode"));
    }

    fn path(name: &str) -> PathBuf {
        PathBuf::from(format!("/m/{name}.mp3"))
    }

    /// One reader, which notes the names of the files it reads in their order. It has begun
    /// on a file called `gate`, and is held there until it is sent word to go on: whatever
    /// is asked for meanwhile is read after that.
    fn reader_at_the_gate() -> (Tags, Arc<Mutex<Vec<String>>>, Sender<()>) {
        let order = Arc::new(Mutex::new(Vec::new()));
        let (started, has_started) = channel();
        let (go, may_go) = channel::<()>();
        let (started, may_go) = (Mutex::new(started), Mutex::new(may_go));
        let read: Read = {
            let order = Arc::clone(&order);
            Arc::new(move |path: &Path| {
                order.lock().unwrap().push(stem(path).into_owned());
                if stem(path) == "gate" {
                    started.lock().unwrap().send(()).unwrap();
                    may_go.lock().unwrap().recv().unwrap();
                }
                made_up(path)
            })
        };
        let mut tags = Tags::reading_with(read, 1);
        tags.want([path("gate").as_path()]);
        has_started.recv().unwrap();
        (tags, order, go)
    }

    #[test]
    fn files_on_screen_are_read_before_the_rest_and_each_file_once() {
        let (mut tags, order, go) = reader_at_the_gate();
        let rest = ["a", "b", "c", "d", "b"].map(path);
        tags.want(rest.iter().map(PathBuf::as_path));
        // Line `x` was on screen for a moment, and then `d` and `c` were.
        tags.want_first([path("x").as_path()]);
        tags.want_first([path("d").as_path(), path("c").as_path()]);
        tags.want_first([path("d").as_path(), path("c").as_path()]);
        go.send(()).unwrap();

        collect_until(&mut tags, |tags| {
            rest.iter().all(|path| tags.get(path).is_some())
        });
        assert_eq!(*order.lock().unwrap(), ["gate", "d", "c", "a", "b"]);
        assert_eq!(
            tags.get(&path("x")),
            None,
            "a line no longer on screen was read"
        );
    }

    #[test]
    fn the_file_that_plays_next_is_read_before_those_on_screen() {
        let (mut tags, order, go) = reader_at_the_gate();
        let rest = ["a", "b", "c", "d"].map(path);
        tags.want(rest.iter().map(PathBuf::as_path));
        tags.want_first([path("d").as_path(), path("c").as_path()]);
        // For a moment `a` was to play next, and then `b` was. It is asked for every time
        // round the loop.
        tags.want_next(&path("a"));
        tags.want_next(&path("b"));
        tags.want_next(&path("b"));
        go.send(()).unwrap();

        collect_until(&mut tags, |tags| {
            rest.iter().all(|path| tags.get(path).is_some())
        });
        assert_eq!(*order.lock().unwrap(), ["gate", "b", "d", "c", "a"]);

        // A file whose tags are in is not asked for again.
        tags.want_next(&path("c"));
        assert!(tags.queue.lock().next.is_none());
    }

    #[test]
    fn a_file_that_is_not_there_is_bad_without_asking_ffprobe() {
        let net = net::testing::unasked();
        assert_eq!(
            read(&net, Path::new("/nonexistent/edm/no-such-file.mp3")),
            Tag::Bad("there is no such file".into())
        );
        assert_eq!(
            read(&net, Path::new("/")),
            Tag::Bad("it is a folder".into())
        );
    }

    #[test]
    fn a_track_on_the_net_is_what_the_site_says_it_is() {
        let net = net::testing::answering(|address| match address {
            a if a.ends_with("v=jNQXAC9IVRw") => Ok(net::testing::track("Me at the zoo", 19)),
            _ => Err("ERROR: [youtube] aaaaaaaaaaa: This video is unavailable".into()),
        });
        assert_eq!(
            read(
                &net,
                Path::new("https://www.youtube.com/watch?v=jNQXAC9IVRw")
            ),
            Tag::Sound {
                title: Some("Me at the zoo".into()),
                duration: Some(19.0)
            }
        );
        assert_eq!(
            read(
                &net,
                Path::new("https://www.youtube.com/watch?v=aaaaaaaaaaa")
            ),
            Tag::Bad("this video is unavailable".into())
        );
        // An address that is in a playlist and names nothing: nobody is asked about it.
        assert_eq!(
            read(&net, Path::new("https://www.youtube.com/feed/library")),
            Tag::Bad("it is no address of anything to play".into())
        );
    }

    #[test]
    fn a_track_on_the_net_is_asked_about_only_when_it_is_on_screen_or_next() {
        let mut tags = Tags::reading_with(Arc::new(made_up), 1);
        let far = [
            PathBuf::from("https://www.youtube.com/watch?v=aaaaaaaaaaa"),
            PathBuf::from("https://www.youtube.com/watch?v=bbbbbbbbbbb"),
            PathBuf::from("https://www.youtube.com/watch?v=ccccccccccc"),
        ];
        let near = PathBuf::from("/m/near.mp3");
        tags.want(far.iter().map(PathBuf::as_path).chain([near.as_path()]));
        collect_until(&mut tags, |tags| tags.get(&near).is_some());
        for far in &far {
            assert_eq!(tags.get(far), None, "{} was asked about", far.display());
        }
        tags.want_first([far[0].as_path()]);
        tags.want_next(&far[1]);
        collect_until(&mut tags, |tags| {
            tags.get(&far[0]).is_some() && tags.get(&far[1]).is_some()
        });
        assert_eq!(tags.get(&far[2]), None);
        // While its title is not known, it goes by its address.
        assert_eq!(tags.title(&far[2]), "youtube.com/watch?v=ccccccccccc");
    }

    #[test]
    fn what_a_list_said_of_a_track_stands_until_more_is_known() {
        let mut tags = Tags::reading_with(Arc::new(made_up), 1);
        let far = Path::new("https://www.youtube.com/watch?v=aaaaaaaaaaa");
        let said = Tag::Sound {
            title: Some("Said by the list".into()),
            duration: Some(204.0),
        };
        tags.seed(far, said.clone());
        assert_eq!(tags.get(far), Some(&said));
        assert_eq!(tags.title(far), "Said by the list");
        // Nothing is asked while that stands, and what is known is not said over.
        tags.want_first([far]);
        tags.want_next(far);
        tags.seed(far, Tag::Bad("another list".into()));
        tags.want([Path::new("/m/after.mp3")]);
        collect_until(&mut tags, |tags| {
            tags.get(Path::new("/m/after.mp3")).is_some()
        });
        assert_eq!(tags.get(far), Some(&said));
        // What playing it showed takes its place.
        let played = Tag::Sound {
            title: Some("Said by the site".into()),
            duration: None,
        };
        tags.set(far, played.clone());
        assert_eq!(tags.get(far), Some(&played));
    }

    #[test]
    fn what_is_forgotten_is_read_anew_when_it_is_wanted() {
        let reads = Arc::new(Mutex::new(0));
        let read: Read = {
            let reads = Arc::clone(&reads);
            Arc::new(move |path: &Path| {
                *reads.lock().unwrap() += 1;
                made_up(path)
            })
        };
        let mut tags = Tags::reading_with(read, 1);
        let song = path("song");
        tags.want_first([song.as_path()]);
        tags.want_next(&song);
        collect_until(&mut tags, |tags| tags.get(&song).is_some());
        assert_eq!(*reads.lock().unwrap(), 1);
        tags.set_bad(&song, "it would not play".into());

        tags.forget(&song);
        assert_eq!(tags.get(&song), None);
        // Asked for in each of the three ways, it is read once more.
        tags.want_next(&song);
        collect_until(&mut tags, |tags| tags.get(&song).is_some());
        assert_eq!(tags.bad(&song), None);
        assert_eq!(*reads.lock().unwrap(), 2);
        tags.forget(&song);
        tags.want_first([song.as_path()]);
        collect_until(&mut tags, |tags| tags.get(&song).is_some());
        assert_eq!(*reads.lock().unwrap(), 3);
        // Forgetting what was never known changes nothing.
        tags.forget(Path::new("/m/never.mp3"));
        assert_eq!(*reads.lock().unwrap(), 3);
    }

    #[test]
    fn a_file_without_tags_goes_by_its_name() {
        assert_eq!(
            stem(Path::new("/music/104 Voodoo People.flac")),
            "104 Voodoo People"
        );
        assert_eq!(stem(Path::new("no-extension")), "no-extension");
        assert_eq!(stem(Path::new("a.b.mp3")), "a.b");
    }
}
