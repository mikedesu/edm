//! The picture that goes with a file of music, such as the cover of its album: where it is
//! found, and how it lies behind the playlist while the file plays.
//!
//! Finding a picture and reading it takes `ffprobe` and `ffmpeg` a tenth of a second or so.
//! So that is done on a thread of its own, and the playlist does not wait for it.
//!
//! A track on the net has no picture inside it and none beside it. Its cover is the picture
//! that stands for it at its site, and that one is fetched from there.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::layout::Layout;
use crate::media::{self, Picture};
use crate::net;
use crate::term::Rgb8;

/// The longest side of a cover as it is kept, in pixels. A terminal shows fewer: a full
/// screen of sextants is some 380 by 150.
const SIDE: u32 = 640;

/// How the names of files end that are taken for pictures.
const PICTURES: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp"];

/// What a picture in a folder of music is called, without its ending, when it is the cover
/// of the album the folder holds. Where there are several, the one named first here is it.
const COVER_NAMES: &[&str] = &["cover", "folder", "front", "album", "albumart"];

/// How long the cover of the file before stays up while that of a file which has just
/// begun is read. Without this the picture would go dark for a moment at every change of
/// file, between two files of one album too, which have the same.
const LINGER: Duration = Duration::from_millis(500);

/// How bright a cover is let be, taken all over: this much of 255, as the eye weighs red,
/// green and blue. A cover lies behind a list that is to be read, in letters that are none
/// too bright themselves. So one that is bright all over is dimmed further than one that is
/// dark with a little light in it, and each is still told for what it is.
const GLOW: f32 = 72.0;

/// The least and the most of its own brightness that a cover is shown at, however bright or
/// dark it is all over.
const SHOWN: (f32, f32) = (0.35, 0.8);

/// How bright a cover is behind what is written over it, as a share of what it is where
/// nothing is: the same half that shows of what lies under the bar.
const BEHIND_TEXT: f32 = 0.5;

/// The share of the width of the terminal that a cover may take, counted from the right.
/// The titles begin at the left, and what is left of this is theirs alone.
const SHARE: f64 = 0.6;

/// The columns at the right edge that a cover keeps clear of. The lengths of the files are
/// written there, in the dimmest letters of the list.
const CLEAR: u32 = 8;

/// The share of its width over which a cover comes up out of the ground at its left edge,
/// where the titles run into it.
const FADE: f32 = 0.35;

/// The fewest columns and lines a cover is shown in. In less there is nothing to be made
/// out of it.
const LEAST: (u32, u32) = (8, 4);

/// Whether the file at `path` is a picture, going by its name.
fn is_picture(path: &Path) -> bool {
    path.extension()
        .and_then(|ending| ending.to_str())
        .is_some_and(|ending| {
            PICTURES
                .iter()
                .any(|kind| ending.eq_ignore_ascii_case(kind))
        })
}

/// The picture that lies beside the file of music at `path`, in a file of its own: one that
/// is named as the music is, else one that is named the way the cover of an album is.
fn beside(path: &Path) -> Option<PathBuf> {
    let own = path.file_stem()?;
    let folder = path.parent()?;
    let mut best: Option<(usize, PathBuf)> = None;
    for entry in fs::read_dir(folder).ok()?.flatten() {
        let found = entry.path();
        if !is_picture(&found) {
            continue;
        }
        let Some(name) = found.file_stem() else {
            continue;
        };
        let named = |name: &str| {
            let names = &mut COVER_NAMES.iter();
            names.position(|cover| name.eq_ignore_ascii_case(cover))
        };
        let place = if name == own {
            0
        } else {
            match name.to_str().and_then(named) {
                Some(place) => place + 1,
                None => continue,
            }
        };
        // Of two that are named alike, `cover.jpg` and `cover.png`, it is the same one
        // every time.
        let better = best
            .as_ref()
            .is_none_or(|(best_place, best_found)| (place, &found) < (*best_place, best_found));
        if better && found.is_file() {
            best = Some((place, found));
        }
    }
    best.map(|(_, found)| found)
}

/// Where the cover of what is at a place in a playlist is to be looked for.
#[derive(Debug, PartialEq, Eq)]
enum Whence {
    /// On disk: inside the file of music, or beside it.
    Disk,
    /// On the net, at this address: the picture that stands for a track at its site.
    Net(String),
    /// Nowhere. It is something on the net with no picture for the asking, and nothing
    /// on disk has anything to do with it.
    Nowhere,
}

/// Where the cover of what is at `path` is to be looked for. What is on the net is never
/// looked for on disk: its address is no path, and `ffprobe` would go and fetch it.
fn whence(path: &Path) -> Whence {
    if !net::is_address(path) {
        return Whence::Disk;
    }
    match net::address_of(path).and_then(|address| address.picture()) {
        Some(picture) => Whence::Net(picture),
        None => Whence::Nowhere,
    }
}

/// Find the picture of the file of music at `path` and read it: the one inside the file if
/// it holds one, else the one beside it. For a track on the net it is the picture that
/// stands for it at its site, which is small as pictures go: `ffmpeg` fetches and reads
/// it. `None` if there is none, or none that can be read.
fn read(path: &Path) -> Option<Picture> {
    match whence(path) {
        Whence::Nowhere => None,
        Whence::Net(picture) => {
            let there = media::Input::stream(&picture, &[])?;
            media::read_picture_from(&there, None, SIDE).ok()
        }
        Whence::Disk => read_from_disk(path),
    }
}

/// The picture inside the file of music at `path` if it holds one, else the one beside it.
fn read_from_disk(path: &Path) -> Option<Picture> {
    if let Ok(Some(stream)) = media::probe_cover(path)
        && let Ok(picture) = media::read_picture(path, Some(stream), SIDE)
    {
        return Some(picture);
    }
    media::read_picture(&beside(path)?, None, SIDE).ok()
}

/// What reads the picture of a file. Tests put something in its place that needs no files.
pub(crate) type Read = Arc<dyn Fn(&Path) -> Option<Picture> + Send + Sync>;

/// The files whose pictures are waiting to be read.
#[derive(Default)]
struct Wanted {
    /// The file that plays first, then the one that comes after it.
    files: VecDeque<PathBuf>,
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
    /// A reader that panics leaves nothing half-done in the queue.
    fn lock(&self) -> MutexGuard<'_, Wanted> {
        self.wanted.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The covers of the file that plays and of the one that comes after it, and the reader
/// that fetches them. No others are kept: a cover is a megabyte, and a playlist is long.
pub struct Covers {
    /// The covers that are wanted, as far as they have been read. `None` for a file that
    /// has none.
    known: HashMap<PathBuf, Option<Arc<Picture>>>,
    playing: Option<PathBuf>,
    next: Option<PathBuf>,
    /// The cover of the file before, and until when it stays up in place of one that is
    /// not read yet.
    held: Option<(Arc<Picture>, Instant)>,
    queue: Arc<Queue>,
    answers: Receiver<(PathBuf, Option<Picture>)>,
}

impl Covers {
    /// Start the reader. It stops when this value is dropped.
    pub fn new() -> Self {
        Self::reading_with(Arc::new(read))
    }

    /// Start a thread that reads the pictures of files with `read`.
    pub(crate) fn reading_with(read: Read) -> Self {
        let queue = Arc::new(Queue::default());
        let (sender, answers) = mpsc::channel();
        let theirs = Arc::clone(&queue);
        thread::spawn(move || work(&theirs, &sender, &*read));
        Self {
            known: HashMap::new(),
            playing: None,
            next: None,
            held: None,
            queue,
            answers,
        }
    }

    /// Say which covers are wanted as of `now`: that of the file that is `playing`, and
    /// that of the file that comes `next`, so that it is there when the sound goes over to
    /// it. Every other is let go of. This is said every time round the player's loop, and
    /// nearly always with nothing new in it.
    pub fn want(&mut self, playing: Option<&Path>, next: Option<&Path>, now: Instant) {
        if self.playing.as_deref() == playing && self.next.as_deref() == next {
            return;
        }
        if self.playing.as_deref() != playing {
            let before = self.playing.as_ref().and_then(|path| self.known.get(path));
            self.held = match (before, playing) {
                // Nothing plays now, so there is nothing to wait for.
                (_, None) => None,
                // The cover of the file before stays up for a moment.
                (Some(Some(picture)), _) => Some((Arc::clone(picture), now + LINGER)),
                // That file had none, and nothing was up.
                (Some(None), _) => None,
                // That file's own was not in yet. What was up for it runs out when it
                // would have anyway: a run of files gone through in a hurry does not
                // keep the cover of the first of them up to its end.
                (None, _) => self.held.take(),
            };
        }
        self.playing = playing.map(Path::to_path_buf);
        self.next = next.map(Path::to_path_buf);
        // A playlist can hold one file twice over, the second time right after the first.
        let wanted = [playing, next.filter(|next| Some(*next) != playing)];
        self.known
            .retain(|path, _| wanted.contains(&Some(path.as_path())));
        let unread = wanted
            .into_iter()
            .flatten()
            .filter(|path| !self.known.contains_key(*path))
            .map(Path::to_path_buf)
            .collect();
        // The reader may be on one of these already, and then reads it twice. That is
        // rare, and costs a moment of a thread that has nothing else to do.
        self.queue.lock().files = unread;
        self.queue.more.notify_all();
    }

    /// Take in what the reader has read since the last time. A cover that is no longer
    /// wanted is let go of.
    pub fn collect(&mut self) {
        while let Ok((path, picture)) = self.answers.try_recv() {
            let wanted = [self.playing.as_deref(), self.next.as_deref()];
            if wanted.contains(&Some(path.as_path())) {
                self.known.insert(path, picture.map(Arc::new));
            }
        }
    }

    /// The cover to show at `now`: that of the file that plays, if it has one. While that
    /// is still being read, the one that was up before it stays for a moment.
    pub fn showing(&self, now: Instant) -> Option<&Arc<Picture>> {
        match self.known.get(self.playing.as_ref()?) {
            Some(picture) => picture.as_ref(),
            None => {
                let held = self.held.as_ref().filter(|(_, until)| now < *until);
                held.map(|(picture, _)| picture)
            }
        }
    }
}

impl Drop for Covers {
    fn drop(&mut self) {
        // The reader is left to finish the file it is on, and is not waited for: a file on
        // a disk that has stopped answering must not keep the program from ending.
        self.queue.lock().closed = true;
        self.queue.more.notify_all();
    }
}

/// Read the pictures of the files in `queue` one after another, until there will be no more
/// or nobody is listening for the answers.
fn work(
    queue: &Queue,
    answers: &Sender<(PathBuf, Option<Picture>)>,
    read: &dyn Fn(&Path) -> Option<Picture>,
) {
    loop {
        let path = {
            let mut wanted = queue.lock();
            loop {
                if wanted.closed {
                    return;
                }
                match wanted.files.pop_front() {
                    Some(path) => break path,
                    None => {
                        wanted = queue
                            .more
                            .wait(wanted)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                }
            }
        };
        let picture = read(&path);
        if answers.send((path, picture)).is_err() {
            return;
        }
    }
}

/// For each pixel of a row of `to`, the pixels of a row of `from` that it stands for, each
/// with the share of it that it makes up. The shares of one pixel add up to one.
fn spans(from: usize, to: usize) -> Vec<Vec<(usize, f32)>> {
    let step = from as f64 / to as f64;
    (0..to)
        .map(|at| {
            let (start, end) = (at as f64 * step, (at + 1) as f64 * step);
            let first = (start as usize).min(from - 1);
            let last = (end.ceil() as usize).clamp(first + 1, from);
            (first..last)
                .map(|pixel| {
                    let covered = end.min((pixel + 1) as f64) - start.max(pixel as f64);
                    (pixel, (covered.max(0.0) / step) as f32)
                })
                .collect()
        })
        .collect()
}

/// `picture` as `width` by `height` pixels, row after row, with the parts of a pixel as
/// they are in a byte: from 0 to 255. Each pixel is the average of the part of the picture
/// that it stands for. Made bigger, a picture keeps its pixels as the squares they are.
fn scaled(picture: &Picture, width: usize, height: usize) -> Vec<[f32; 3]> {
    let source = picture.rgb.as_chunks::<3>().0;
    let across = spans(picture.width as usize, width);
    let down = spans(picture.height as usize, height);
    let mut pixels = Vec::with_capacity(width * height);
    for rows in &down {
        for columns in &across {
            let mut sum = [0.0f32; 3];
            for &(y, tall) in rows {
                let row = &source[y * picture.width as usize..];
                for &(x, wide) in columns {
                    let share = tall * wide;
                    for (part, value) in sum.iter_mut().zip(row[x]) {
                        *part += f32::from(value) * share;
                    }
                }
            }
            pixels.push(sum);
        }
    }
    pixels
}

/// How much of a cover shows at a place across it, from 0 at its left edge to 1 at its
/// right: it comes up out of the ground over the first part, with no step at either end
/// of the rise.
fn fade(across: f32) -> f32 {
    let risen = (across / FADE).clamp(0.0, 1.0);
    risen * risen * (3.0 - 2.0 * risen)
}

/// A part of a pixel as a byte.
fn byte(part: f32) -> u8 {
    part.round().clamp(0.0, 255.0) as u8
}

/// The share of its own brightness that a cover of these pixels is shown at.
fn shown(pixels: &[[f32; 3]]) -> f32 {
    // How bright each pixel is to the eye, which takes green for brighter than red, and
    // red for brighter than blue.
    let bright = |[red, green, blue]: &[f32; 3]| 0.299 * red + 0.587 * green + 0.114 * blue;
    let all_over = pixels.iter().map(bright).sum::<f32>() / pixels.len().max(1) as f32;
    // A cover that is black all over is shown at the most there is, like any dark one.
    (GLOW / all_over.max(1.0)).clamp(SHOWN.0, SHOWN.1)
}

/// Where a cover may lie, and what it is drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// The columns of the terminal.
    pub cols: u32,
    /// The first line of the list, and how many lines it has.
    pub list: (u32, u32),
    /// The size of a cell in pixels of the screen, as (width, height).
    pub cell_px: (u32, u32),
    /// The sub-pixels that the glyphs give a cell, as (columns, rows).
    pub subpixels: (u32, u32),
}

/// A cover as it lies behind the list: in the corner at the bottom right, as big as the
/// lines of the list and its share of the width allow, dimmed, and coming up out of the
/// ground at its left edge.
///
/// A cell of a terminal holds one glyph in two colours. Where nothing is written, the glyph
/// is a block that shows the picture, a few sub-pixels to the cell. Where a letter is
/// written, the letter is the glyph, and all the picture can give the cell is the one
/// colour behind the letter. That colour is what [`Backdrop::light`] is for.
#[derive(Debug)]
pub struct Backdrop {
    /// Its size in sub-pixels, and the cell of its top left corner.
    at: Layout,
    /// Its size in cells.
    cols: u32,
    rows: u32,
    /// Its pixels as they are drawn where nothing is written over them: red, green, blue
    /// and alpha.
    rgba: Vec<u8>,
    /// The light it gives the ground behind what is written over it, for each of its
    /// cells, row after row.
    light: Vec<Rgb8>,
}

impl Backdrop {
    /// Lay `picture` in `room`, over a ground of the colour `ground`. `None` if there is
    /// no room for it worth the name.
    pub fn lay(picture: &Picture, room: &Room, ground: Rgb8) -> Option<Self> {
        let (first, lines) = room.list;
        let (sub_x, sub_y) = room.subpixels;
        let right = room.cols.checked_sub(CLEAR)?;
        let left = room.cols - (f64::from(room.cols) * SHARE) as u32;
        let wide = right.checked_sub(left)?;
        if wide < LEAST.0 || lines < LEAST.1 || picture.width == 0 || picture.height == 0 {
            return None;
        }
        let aspect = f64::from(picture.width) / f64::from(picture.height);
        let fit = Layout::fit((wide, lines), room.cell_px, room.subpixels, aspect);
        let (cols, rows) = (fit.width / sub_x, fit.height / sub_y);
        if cols < LEAST.0 || rows < LEAST.1 {
            return None;
        }

        let (width, height) = (fit.width as usize, fit.height as usize);
        let pixels = scaled(picture, width, height);
        let shown = shown(&pixels);
        let shows: Vec<f32> = (0..width)
            .map(|x| shown * fade((x as f32 + 0.5) / width as f32))
            .collect();
        let mut rgba = Vec::with_capacity(width * height * 4);
        for (pixel, shows) in pixels.iter().zip(shows.iter().cycle()) {
            let [red, green, blue] =
                [0, 1, 2].map(|part| byte(f32::from(ground[part]) + pixel[part] * shows));
            rgba.extend([red, green, blue, 255]);
        }
        let (sub_x, sub_y) = (sub_x as usize, sub_y as usize);
        let mut light = Vec::with_capacity((cols * rows) as usize);
        for row in 0..rows as usize {
            for col in 0..cols as usize {
                let mut sum = [0.0f32; 3];
                for y in row * sub_y..(row + 1) * sub_y {
                    for x in col * sub_x..(col + 1) * sub_x {
                        for (part, value) in sum.iter_mut().zip(pixels[y * width + x]) {
                            *part += value * shows[x];
                        }
                    }
                }
                let share = BEHIND_TEXT / (sub_x * sub_y) as f32;
                light.push(sum.map(|part| byte(part * share)));
            }
        }
        Some(Self {
            // A list is filled from the top, and its titles begin at the left. The corner
            // that is furthest from both is where a cover is least in the way.
            at: Layout {
                width: fit.width,
                height: fit.height,
                x: right - cols,
                y: first + lines - rows,
            },
            cols,
            rows,
            rgba,
            light,
        })
    }

    /// The pixels to draw before anything is written, and where they go: their size in
    /// sub-pixels, and the cell of the top left corner.
    pub fn pixels(&self) -> (&[u8], Layout) {
        (&self.rgba, self.at)
    }

    /// The light that the cover gives the ground behind what is written at cell (`x`,
    /// `y`), to be added to the colour of that ground. Away from the cover it is none.
    pub fn light(&self, x: u32, y: u32) -> Rgb8 {
        let inside = (self.at.x..self.at.x + self.cols).contains(&x)
            && (self.at.y..self.at.y + self.rows).contains(&y);
        if !inside {
            return [0; 3];
        }
        self.light[((y - self.at.y) * self.cols + (x - self.at.x)) as usize]
    }
}

/// The cover that was last laid behind the playlist, kept so that it is laid anew only
/// when the picture or the room for it is another.
#[derive(Default)]
pub struct Laid {
    from: Option<(Arc<Picture>, Room)>,
    backdrop: Option<Backdrop>,
}

impl Laid {
    /// Whether `picture` is the one that was last laid, or was to be: none, if none was.
    pub fn holds(&self, picture: Option<&Arc<Picture>>) -> bool {
        match (&self.from, picture) {
            (None, None) => true,
            (Some((from, _)), Some(picture)) => Arc::ptr_eq(from, picture),
            _ => false,
        }
    }

    /// `picture` as it lies in `room` over a ground of the colour `ground`, if there is a
    /// picture and room for it.
    pub fn lay(
        &mut self,
        picture: Option<&Arc<Picture>>,
        room: Room,
        ground: Rgb8,
    ) -> Option<&Backdrop> {
        let Some(picture) = picture else {
            *self = Self::default();
            return None;
        };
        let same =
            matches!(&self.from, Some((from, was)) if Arc::ptr_eq(from, picture) && *was == room);
        if !same {
            self.backdrop = Backdrop::lay(picture, &room, ground);
            self.from = Some((Arc::clone(picture), room));
        }
        self.backdrop.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::testing::Scratch;
    use std::sync::mpsc::channel;

    /// A picture that is one colour all over.
    fn plain(width: u32, height: u32, colour: [u8; 3]) -> Picture {
        Picture {
            width,
            height,
            rgb: colour.repeat((width * height) as usize),
        }
    }

    const WHITE: [u8; 3] = [255; 3];

    #[test]
    fn a_picture_is_told_by_how_the_name_ends() {
        for name in ["cover.jpg", "Folder.JPEG", "a/b/front.png", "thumb.webp"] {
            assert!(is_picture(Path::new(name)), "{name}");
        }
        for name in ["cover", "cover.flac", "jpg", "cover.jpg.txt", "notes.pdf"] {
            assert!(!is_picture(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn the_cover_of_a_folder_is_told_by_its_name_whatever_the_capitals() {
        let scratch = Scratch::new();
        let song = scratch.file("album/01 song.flac");
        assert_eq!(beside(&song), None);
        // Pictures that are not the cover: the back of it, and one of some hundred that a
        // maker of music left lying about.
        scratch.file("album/back.jpg");
        scratch.file("album/image_03aa852d.jpeg");
        scratch.file("album/cover.txt");
        scratch.folder("album/front.png");
        assert_eq!(beside(&song), None);

        let album = scratch.file("album/ALBUM.PNG");
        assert_eq!(beside(&song), Some(album));
        let folder = scratch.file("album/Folder.jpg");
        assert_eq!(beside(&song), Some(folder));
        let cover = scratch.file("album/cover.png");
        assert_eq!(beside(&song), Some(cover));
        // Of two with the one name, it is the same one each time.
        let first = scratch.file("album/cover.jpg");
        assert_eq!(beside(&song), Some(first));
    }

    #[test]
    fn a_picture_named_as_the_music_is_goes_before_the_cover_of_the_folder() {
        let scratch = Scratch::new();
        let song = scratch.file("loose/a song [x1].m4a");
        let other = scratch.file("loose/another.m4a");
        scratch.file("loose/cover.jpg");
        let own = scratch.file("loose/a song [x1].webp");
        assert_eq!(beside(&song), Some(own));
        assert_eq!(beside(&other), Some(scratch.path().join("loose/cover.jpg")));
        // A folder that cannot be looked into has no cover to give.
        assert_eq!(beside(Path::new("/nonexistent/edm/song.mp3")), None);
    }

    #[test]
    fn the_cover_inside_a_file_goes_before_the_one_beside_it() {
        use crate::media::testing::{flac, picture_file};
        let scratch = Scratch::new();
        let (inside, outside) = (plain(6, 4, [200, 30, 90]), plain(4, 6, [20, 160, 250]));
        let bare = flac(&scratch.path().join("album/01 bare.flac"), None);
        let own = flac(&scratch.path().join("album/02 own.flac"), Some(&inside));
        assert_eq!(read(&bare), None);
        assert_eq!(read(&own), Some(inside.clone()));

        picture_file(&scratch.path().join("album/cover.png"), &outside);
        assert_eq!(read(&bare), Some(outside.clone()));
        assert_eq!(read(&own), Some(inside));
        // A cover that is no picture at all is as good as none.
        std::fs::write(scratch.path().join("album/cover.png"), b"not a picture").unwrap();
        assert_eq!(read(&bare), None);
        // A file that is not there has the cover of the folder it would be in, and no
        // harm comes of it: it is never the file that plays.
        picture_file(&scratch.path().join("album/cover.png"), &outside);
        assert_eq!(
            read(&scratch.path().join("album/03 gone.flac")),
            Some(outside)
        );
        assert_eq!(read(Path::new("/nonexistent/edm/gone.flac")), None);
    }

    /// A cover made up from the name of a file: `/m/abc.mp3` has one that is as many pixels
    /// wide as its name has letters. A file named `none` has no cover.
    fn made_up(path: &Path) -> Option<Picture> {
        let name = path.file_stem()?.to_str()?;
        (name != "none").then(|| plain(name.len() as u32, 1, WHITE))
    }

    fn path(name: &str) -> PathBuf {
        PathBuf::from(format!("/m/{name}.mp3"))
    }

    /// Take in answers until `done` says there are enough, or give up after a while.
    fn collect_until(covers: &mut Covers, done: impl Fn(&Covers) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(covers) {
            assert!(Instant::now() < deadline, "the reader never answered");
            covers.collect();
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// How wide the cover is that shows at `now`.
    fn showing(covers: &Covers, now: Instant) -> Option<u32> {
        covers.showing(now).map(|picture| picture.width)
    }

    #[test]
    fn the_cover_of_the_file_that_plays_shows_once_it_is_read() {
        let mut covers = Covers::reading_with(Arc::new(made_up));
        let now = Instant::now();
        assert_eq!(showing(&covers, now), None);
        covers.collect();
        assert_eq!(showing(&covers, now), None);

        let song = path("song");
        covers.want(Some(&song), None, now);
        collect_until(&mut covers, |covers| covers.known.contains_key(&song));
        assert_eq!(showing(&covers, now), Some(4));
        // It shows for as long as the file plays, and not a moment longer.
        let later = now + Duration::from_secs(3600);
        assert_eq!(showing(&covers, later), Some(4));
        covers.want(None, None, later);
        assert_eq!(showing(&covers, later), None);
        assert!(covers.known.is_empty());
    }

    #[test]
    fn a_track_on_the_net_is_not_looked_for_on_disk_and_only_a_video_has_a_picture() {
        assert_eq!(whence(Path::new("/music/album/song.flac")), Whence::Disk);
        assert_eq!(
            whence(Path::new("https://www.youtube.com/watch?v=jNQXAC9IVRw")),
            Whence::Net("https://i.ytimg.com/vi/jNQXAC9IVRw/mqdefault.jpg".into())
        );
        // None of these has a picture at its site for the asking: a playlist, an address
        // of Spotify, and an address in a playlist that names nothing. Nothing is
        // fetched for them, and nothing is looked for on disk.
        for place in [
            "https://www.youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w",
            "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT",
            "https://www.youtube.com/feed/library",
            "https://example.com/cover.jpg",
        ] {
            assert_eq!(whence(Path::new(place)), Whence::Nowhere, "{place}");
            assert_eq!(read(Path::new(place)), None, "{place}");
        }
    }

    #[test]
    fn a_file_with_no_cover_shows_none() {
        let mut covers = Covers::reading_with(Arc::new(made_up));
        let now = Instant::now();
        let none = path("none");
        covers.want(Some(&none), None, now);
        collect_until(&mut covers, |covers| covers.known.contains_key(&none));
        assert_eq!(showing(&covers, now), None);
    }

    /// A reader that notes the names of the files it reads in their order. It has begun on
    /// a file called `gate`, and is held there until it is sent word to go on: whatever is
    /// asked for meanwhile is read after that.
    fn reader_at_the_gate(now: Instant) -> (Covers, Arc<Mutex<Vec<String>>>, Sender<()>) {
        let order = Arc::new(Mutex::new(Vec::new()));
        let (started, has_started) = channel();
        let (go, may_go) = channel::<()>();
        let (started, may_go) = (Mutex::new(started), Mutex::new(may_go));
        let read: Read = {
            let order = Arc::clone(&order);
            Arc::new(move |path: &Path| {
                let name = path.file_stem().unwrap().to_str().unwrap().to_string();
                order.lock().unwrap().push(name.clone());
                if name == "gate" {
                    started.lock().unwrap().send(()).unwrap();
                    may_go.lock().unwrap().recv().unwrap();
                }
                made_up(path)
            })
        };
        let mut covers = Covers::reading_with(read);
        covers.want(Some(&path("gate")), None, now);
        has_started.recv().unwrap();
        (covers, order, go)
    }

    /// A reader that is held up over every file whose name begins with `slow`, until it is
    /// sent word to go on, or nobody is left to send it.
    fn held_up() -> (Read, Sender<()>) {
        let (go, may_go) = channel::<()>();
        let may_go = Mutex::new(may_go);
        let read: Read = Arc::new(move |path: &Path| {
            if path
                .file_stem()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"slow"))
            {
                let _ = may_go.lock().unwrap().recv();
            }
            made_up(path)
        });
        (read, go)
    }

    #[test]
    fn the_cover_of_the_file_before_stays_up_for_a_moment_and_no_longer() {
        let (read, go) = held_up();
        let mut covers = Covers::reading_with(read);
        let now = Instant::now();
        let song = path("song");
        covers.want(Some(&song), None, now);
        collect_until(&mut covers, |covers| covers.known.contains_key(&song));
        assert_eq!(showing(&covers, now), Some(4));

        // Another file begins, and the reader is held up over its cover.
        let begun = now + Duration::from_secs(60);
        covers.want(Some(&path("slow")), None, begun);
        assert_eq!(
            showing(&covers, begun),
            Some(4),
            "the cover of the file before"
        );
        let nearly = begun + LINGER - Duration::from_millis(1);
        assert_eq!(showing(&covers, nearly), Some(4));
        assert_eq!(
            showing(&covers, begun + LINGER),
            None,
            "it has stayed long enough"
        );

        // A third file, begun while the cover of the first is still up for the second:
        // that cover runs out when it would have, and is given no more time.
        let third = path("slower");
        covers.want(Some(&third), None, nearly);
        assert_eq!(showing(&covers, nearly), Some(4));
        assert_eq!(showing(&covers, begun + LINGER), None);

        // Once the cover of the file that plays is in, that is the one.
        go.send(()).unwrap();
        go.send(()).unwrap();
        collect_until(&mut covers, |covers| covers.known.contains_key(&third));
        assert_eq!(showing(&covers, nearly), Some(6));
        assert_eq!(showing(&covers, begun + LINGER), Some(6));
    }

    #[test]
    fn when_the_sound_stops_nothing_stays_up_for_what_plays_next() {
        let (read, go) = held_up();
        let mut covers = Covers::reading_with(read);
        let now = Instant::now();
        let song = path("song");
        covers.want(Some(&song), None, now);
        collect_until(&mut covers, |covers| covers.known.contains_key(&song));
        // Another file begins, with the cover of the song up for it. Then the sound stops.
        covers.want(Some(&path("slow")), None, now);
        assert_eq!(showing(&covers, now), Some(4));
        covers.want(None, None, now);
        assert_eq!(showing(&covers, now), None);
        // What plays next has nothing to show until its own cover is read: the song was
        // two files ago.
        covers.want(Some(&path("slower")), None, now);
        assert_eq!(showing(&covers, now), None);
        drop(go);
    }

    #[test]
    fn a_file_with_no_cover_leaves_nothing_up_for_the_file_after_it() {
        let mut covers = Covers::reading_with(Arc::new(made_up));
        let now = Instant::now();
        let (song, none) = (path("song"), path("none"));
        covers.want(Some(&song), None, now);
        collect_until(&mut covers, |covers| covers.known.contains_key(&song));
        covers.want(Some(&none), None, now);
        // The cover of the song is up until it is known that this file has none.
        assert_eq!(showing(&covers, now), Some(4));
        collect_until(&mut covers, |covers| covers.known.contains_key(&none));
        assert_eq!(showing(&covers, now), None);
        // And nothing of it comes back with the file after.
        covers.want(Some(&path("gone")), None, now);
        assert_eq!(showing(&covers, now), None);
    }

    #[test]
    fn the_cover_of_the_next_file_is_there_when_the_sound_goes_over_to_it() {
        let mut covers = Covers::reading_with(Arc::new(made_up));
        let now = Instant::now();
        let (one, three) = (path("one"), path("three"));
        covers.want(Some(&one), None, now);
        collect_until(&mut covers, |covers| covers.known.contains_key(&one));
        // Near its end, the file after it is lined up.
        covers.want(Some(&one), Some(&three), now);
        collect_until(&mut covers, |covers| covers.known.contains_key(&three));
        assert_eq!(showing(&covers, now), Some(3), "the file that plays");
        // The sound goes over: the cover does at once, with nothing read.
        covers.want(Some(&three), None, now);
        assert_eq!(showing(&covers, now), Some(5));
        assert_eq!(
            covers.known.len(),
            1,
            "the cover of the file before is let go of"
        );
        assert!(covers.queue.lock().files.is_empty());
    }

    #[test]
    fn of_files_gone_through_in_a_hurry_only_the_last_is_read() {
        let now = Instant::now();
        let (mut covers, order, go) = reader_at_the_gate(now);
        // The key for the next file is held down.
        for name in ["a", "b", "c", "d"] {
            covers.want(Some(&path(name)), None, now);
        }
        // The same thing said again changes nothing.
        covers.want(Some(&path("d")), None, now);
        go.send(()).unwrap();
        let last = path("d");
        collect_until(&mut covers, |covers| covers.known.contains_key(&last));
        assert_eq!(*order.lock().unwrap(), ["gate", "d"]);
        // What was read for a file that is no longer wanted is let go of.
        assert_eq!(covers.known.len(), 1);
        assert_eq!(showing(&covers, now), Some(1));
    }

    #[test]
    fn the_file_that_plays_is_read_before_the_one_that_comes_next() {
        let now = Instant::now();
        let (mut covers, order, go) = reader_at_the_gate(now);
        let (plays, next) = (path("plays"), path("next"));
        covers.want(Some(&plays), Some(&next), now);
        go.send(()).unwrap();
        collect_until(&mut covers, |covers| covers.known.len() == 2);
        assert_eq!(*order.lock().unwrap(), ["gate", "plays", "next"]);

        // One file twice over in a playlist, the second time right after the first, is
        // read once.
        let (mut covers, order, go) = reader_at_the_gate(now);
        covers.want(Some(&plays), Some(&plays), now);
        covers.want(Some(&next), None, now + Duration::from_secs(1));
        go.send(()).unwrap();
        collect_until(&mut covers, |covers| covers.known.contains_key(&next));
        assert_eq!(*order.lock().unwrap(), ["gate", "next"]);
        let (mut covers, order, go) = reader_at_the_gate(now);
        covers.want(Some(&plays), Some(&plays), now);
        go.send(()).unwrap();
        collect_until(&mut covers, |covers| covers.known.contains_key(&plays));
        covers.want(Some(&next), None, now);
        collect_until(&mut covers, |covers| covers.known.contains_key(&next));
        assert_eq!(*order.lock().unwrap(), ["gate", "plays", "next"]);
    }

    #[test]
    fn the_shares_of_a_pixel_add_up_to_one_whatever_the_sizes() {
        for (from, to) in [
            (1, 1),
            (1, 7),
            (7, 1),
            (640, 180),
            (360, 135),
            (100, 400),
            (3, 2),
        ] {
            let spans = spans(from, to);
            assert_eq!(spans.len(), to);
            for (at, span) in spans.iter().enumerate() {
                let whole: f32 = span.iter().map(|&(_, share)| share).sum();
                assert!(
                    (whole - 1.0).abs() < 1e-4,
                    "{from} to {to}, pixel {at}: {whole}"
                );
                assert!(span.iter().all(|&(pixel, _)| pixel < from));
            }
            // Between them they stand for the whole row, each pixel of it as much as any.
            let mut stood_for = vec![0.0f32; from];
            for span in &spans {
                for &(pixel, share) in span {
                    stood_for[pixel] += share;
                }
            }
            let each = to as f32 / from as f32;
            for (pixel, share) in stood_for.iter().enumerate() {
                assert!(
                    (share - each).abs() < 1e-3,
                    "{from} to {to}, pixel {pixel}: {share}"
                );
            }
        }
    }

    #[test]
    fn a_smaller_picture_is_the_average_of_what_each_pixel_stands_for() {
        // Four pixels by two: red and black at the left, white at the right.
        let picture = Picture {
            width: 4,
            height: 2,
            rgb: [
                [200, 0, 0],
                [0, 0, 0],
                [255, 255, 255],
                [255, 255, 255],
                [0, 0, 0],
                [200, 0, 0],
                [255, 255, 255],
                [255, 255, 255],
            ]
            .concat(),
        };
        assert_eq!(scaled(&picture, 2, 1), [[100.0, 0.0, 0.0], [255.0; 3]]);
        assert_eq!(scaled(&picture, 1, 1), [[177.5, 127.5, 127.5]]);
        // As it is, it stays as it is.
        let same: Vec<[f32; 3]> = picture
            .rgb
            .as_chunks::<3>()
            .0
            .iter()
            .map(|pixel| pixel.map(f32::from))
            .collect();
        assert_eq!(scaled(&picture, 4, 2), same);
    }

    #[test]
    fn a_bigger_picture_keeps_its_pixels_as_squares() {
        let picture = Picture {
            width: 2,
            height: 1,
            rgb: [[10, 20, 30], [200, 100, 0]].concat(),
        };
        let bigger = scaled(&picture, 4, 2);
        let (left, right) = ([10.0, 20.0, 30.0], [200.0, 100.0, 0.0]);
        assert_eq!(bigger, [left, left, right, right, left, left, right, right]);
    }

    /// A full screen of sextants, with cells twice as high as they are wide.
    const FULL: Room = Room {
        cols: 190,
        list: (2, 45),
        cell_px: (10, 20),
        subpixels: (2, 3),
    };

    const BLACK: Rgb8 = [0; 3];

    /// The red of the pixel of a backdrop at (`x`, `y`), counted in sub-pixels.
    fn red_at(backdrop: &Backdrop, x: u32, y: u32) -> u8 {
        let (pixels, at) = backdrop.pixels();
        pixels[((y * at.width + x) * 4) as usize]
    }

    #[test]
    fn a_cover_lies_in_the_bottom_right_corner_of_the_list_clear_of_the_lengths() {
        // A square one is as high as the list, and its share of the width has room to spare.
        let backdrop = Backdrop::lay(&plain(600, 600, WHITE), &FULL, BLACK).expect("room");
        let (pixels, at) = backdrop.pixels();
        let expected = Layout {
            width: 90 * 2,
            height: 45 * 3,
            x: 190 - 8 - 90,
            y: 2,
        };
        assert_eq!(at, expected);
        assert_eq!(pixels.len(), at.frame_bytes());
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );

        // In a pane that is high and narrow it is as wide as its share of the width, and
        // lies at the bottom, where a list that is filled from the top comes last.
        let narrow = Room {
            cols: 60,
            list: (2, 35),
            ..FULL
        };
        let backdrop = Backdrop::lay(&plain(600, 600, WHITE), &narrow, BLACK).expect("room");
        let expected = Layout {
            width: 28 * 2,
            height: 14 * 3,
            x: 60 - 8 - 28,
            y: 2 + 35 - 14,
        };
        assert_eq!(backdrop.pixels().1, expected);

        // A picture that is wider than high, as a film site gives them, likewise.
        let backdrop = Backdrop::lay(&plain(1280, 720, WHITE), &FULL, BLACK).expect("room");
        let at = backdrop.pixels().1;
        assert_eq!((at.width / 2, at.height / 3), (106, 30));
        assert_eq!((at.x, at.y), (190 - 8 - 106, 2 + 45 - 30));
    }

    #[test]
    fn a_cover_keeps_its_shape_and_covers_whole_cells_with_every_set_of_glyphs() {
        for subpixels in [(1, 2), (2, 2), (2, 3), (2, 4)] {
            for (cols, lines, cell_px) in
                [(190, 45, (10, 20)), (123, 31, (9, 19)), (80, 19, (1, 2))]
            {
                let room = Room {
                    cols,
                    list: (2, lines),
                    cell_px,
                    subpixels,
                };
                let backdrop = Backdrop::lay(&plain(500, 500, WHITE), &room, BLACK).expect("room");
                let at = backdrop.pixels().1;
                assert_eq!(at.width % subpixels.0, 0);
                assert_eq!(at.height % subpixels.1, 0);
                let (wide, high) = (at.width / subpixels.0, at.height / subpixels.1);
                // Inside the list, and clear of the lengths at the right edge.
                assert_eq!(at.x + wide, cols - CLEAR);
                assert_eq!(at.y + high, 2 + lines);
                assert!(at.y >= 2 && at.x >= cols - (f64::from(cols) * SHARE) as u32);
                // Square on the screen, to within the cell that it is rounded to.
                let (on_screen_w, on_screen_h) = (wide * cell_px.0, high * cell_px.1);
                assert!(
                    on_screen_w.abs_diff(on_screen_h) <= cell_px.1,
                    "{on_screen_w} by {on_screen_h} pixels in {room:?}"
                );
            }
        }
    }

    #[test]
    fn a_terminal_with_no_room_has_no_cover() {
        let picture = plain(600, 600, WHITE);
        let room = |cols, lines| Room {
            cols,
            list: (0, lines),
            ..FULL
        };
        assert!(Backdrop::lay(&picture, &room(190, 45), BLACK).is_some());
        // Too few lines, too few columns, and none at all.
        assert!(Backdrop::lay(&picture, &room(190, 3), BLACK).is_none());
        assert!(Backdrop::lay(&picture, &room(26, 45), BLACK).is_none());
        assert!(Backdrop::lay(&picture, &room(7, 45), BLACK).is_none());
        assert!(Backdrop::lay(&picture, &room(0, 0), BLACK).is_none());
        // A picture that is a line across leaves nothing to show in the room there is.
        assert!(Backdrop::lay(&plain(2000, 10, WHITE), &room(190, 45), BLACK).is_none());
        // The least there is room for.
        assert!(Backdrop::lay(&picture, &room(40, 4), BLACK).is_some());
    }

    #[test]
    fn a_cover_comes_up_out_of_the_ground_at_its_left_edge() {
        let ground = [10, 20, 30];
        let backdrop = Backdrop::lay(&plain(600, 600, WHITE), &FULL, ground).expect("room");
        let (pixels, at) = backdrop.pixels();
        // At the very edge it is the ground, and it gets no darker on the way across.
        assert_eq!(pixels[..3], ground);
        let row: Vec<u8> = (0..at.width).map(|x| red_at(&backdrop, x, 7)).collect();
        assert!(row.is_sorted(), "{row:?}");
        // Past the part it comes up over, it is as bright as it gets.
        let risen = (at.width as f32 * FADE).ceil() as usize;
        let full = *row.last().expect("a row");
        assert!(row[risen..].iter().all(|&red| red == full));
        assert!(row[risen / 2] > 10 && row[risen / 2] < full);
        // Every row is the same: the picture is one colour.
        assert_eq!(red_at(&backdrop, at.width - 1, at.height - 1), full);
    }

    #[test]
    fn a_cover_that_is_bright_all_over_is_dimmed_further_than_a_dark_one() {
        let brightest = |colour: [u8; 3]| {
            let backdrop = Backdrop::lay(&plain(600, 600, colour), &FULL, BLACK).expect("room");
            let at = backdrop.pixels().1;
            red_at(&backdrop, at.width - 1, 0)
        };
        // White is shown at the least there is, and nearly black at the most.
        assert_eq!(brightest(WHITE), (255.0 * SHOWN.0).round() as u8);
        assert_eq!(brightest([20; 3]), (20.0 * SHOWN.1).round() as u8);
        assert_eq!(brightest([0; 3]), 0);
        // In between, a cover is as bright all over as any other.
        assert_eq!(brightest([120; 3]), GLOW as u8);
        assert_eq!(brightest([160; 3]), GLOW as u8);
        // What counts is how bright it is to the eye: blue is dark, and green is not.
        assert!(shown(&[[0.0, 0.0, 255.0]]) > shown(&[[0.0, 255.0, 0.0]]));
        assert_eq!(shown(&[]), SHOWN.1);
    }

    #[test]
    fn behind_what_is_written_over_it_a_cover_gives_half_its_light() {
        let backdrop = Backdrop::lay(&plain(600, 600, [200, 100, 50]), &FULL, BLACK).expect("room");
        let (pixels, at) = backdrop.pixels();
        let (right, bottom) = (at.x + at.width / 2 - 1, at.y + at.height / 3 - 1);
        let shows = &pixels[pixels.len() - 4..pixels.len() - 1];
        let light = backdrop.light(right, bottom);
        for (part, shown) in light.iter().zip(shows) {
            let half = f32::from(*shown) / 2.0;
            assert!(
                (f32::from(*part) - half).abs() <= 1.0,
                "{light:?} of {shows:?}"
            );
        }
        // Where the cover comes up out of the ground, so does its light.
        assert_eq!(backdrop.light(at.x, at.y), [0; 3]);
        let across: Vec<u8> = (at.x..=right).map(|x| backdrop.light(x, at.y)[0]).collect();
        assert!(across.is_sorted(), "{across:?}");
    }

    #[test]
    fn the_light_behind_a_letter_is_that_of_the_whole_cell() {
        // A column of white and a column of black to each cell, all the way across.
        let stripes = Picture {
            width: 180,
            height: 180,
            rgb: [[255, 255, 255], [0, 0, 0]].concat().repeat(90 * 180),
        };
        let backdrop = Backdrop::lay(&stripes, &FULL, BLACK).expect("room");
        let (pixels, at) = backdrop.pixels();
        assert_eq!(at.width, 180);
        let last = &pixels[pixels.len() - 8..];
        assert!(last[0] > 0 && last[4] == 0, "a white and a black: {last:?}");
        let light = backdrop.light(at.x + 89, at.y + 44);
        let half_of_both = f32::from(last[0]) / 2.0 / 2.0;
        assert!(
            (f32::from(light[0]) - half_of_both).abs() <= 1.0,
            "{light:?}"
        );
    }

    #[test]
    fn away_from_the_cover_there_is_no_light() {
        let backdrop = Backdrop::lay(&plain(600, 600, WHITE), &FULL, BLACK).expect("room");
        let at = backdrop.pixels().1;
        let (right, bottom) = (at.x + at.width / 2, at.y + at.height / 3);
        assert_ne!(backdrop.light(right - 1, bottom - 1), [0; 3]);
        assert_ne!(backdrop.light(right - 1, at.y), [0; 3]);
        // The columns kept clear at the right, the heading above and the note below, and
        // the left of the list.
        for (x, y) in [
            (right, at.y),
            (189, bottom - 1),
            (right - 1, at.y - 1),
            (right - 1, 0),
            (right - 1, bottom),
            (at.x - 1, bottom - 1),
            (0, at.y),
            (u32::MAX, u32::MAX),
        ] {
            assert_eq!(backdrop.light(x, y), [0; 3], "at {x}, {y}");
        }
    }

    #[test]
    fn a_cover_is_laid_for_the_picture_and_the_room_there_is() {
        let mut laid = Laid::default();
        assert!(laid.holds(None));
        assert!(laid.lay(None, FULL, BLACK).is_none());

        let (one, other) = (
            Arc::new(plain(600, 600, WHITE)),
            Arc::new(plain(600, 600, WHITE)),
        );
        assert!(!laid.holds(Some(&one)));
        let first = laid.lay(Some(&one), FULL, BLACK).expect("room").pixels();
        let (first, at) = (first.0.as_ptr(), first.1);
        assert!(laid.holds(Some(&one)));
        assert!(!laid.holds(Some(&other)), "another picture, if alike");
        assert!(!laid.holds(None));
        // Asked for again, it is the one that was laid, and is not laid anew.
        let again = laid.lay(Some(&one), FULL, BLACK).expect("room").pixels();
        assert_eq!((again.0.as_ptr(), again.1), (first, at));

        // Another room, and it is laid for that.
        let smaller = Room {
            cols: 100,
            list: (2, 23),
            ..FULL
        };
        let relaid = laid
            .lay(Some(&one), smaller, BLACK)
            .expect("room")
            .pixels()
            .1;
        assert_eq!((relaid.width / 2, relaid.height / 3), (46, 23));
        assert!(laid.holds(Some(&one)));
        // With no room for it, it is still the picture that was to be laid.
        let none = Room {
            cols: 10,
            list: (0, 2),
            ..FULL
        };
        assert!(laid.lay(Some(&one), none, BLACK).is_none());
        assert!(laid.holds(Some(&one)));
        // With no picture, there is none.
        assert!(laid.lay(None, FULL, BLACK).is_none());
        assert!(laid.holds(None));
    }
}
