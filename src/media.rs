//! Media input: stream facts from `ffprobe`, raw frames and samples from `ffmpeg` child
//! processes.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

use crate::Result;

/// Fastest frame rate taken at face value. For some streams ffprobe reports a time base such
/// as 90000/1 in place of a real rate.
const MAX_FPS: f64 = 240.0;

/// Rate assumed when the file states none that is usable.
const FALLBACK_RATE: FrameRate = FrameRate { num: 30, den: 1 };

/// Requested size of the frame pipe. Room for a few frames lets ffmpeg decode ahead.
const PIPE_BYTES: libc::c_int = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}

impl FrameRate {
    pub fn per_second(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }

    /// Parse ffprobe's `num/den` form. Zero and implausibly high rates are rejected.
    fn parse(text: &str) -> Option<Self> {
        let (num, den) = text.trim().split_once('/')?;
        let rate = Self {
            num: num.parse().ok()?,
            den: den.parse().ok()?,
        };
        (rate.num > 0 && rate.den > 0 && rate.per_second() <= MAX_FPS).then_some(rate)
    }

    /// The lower of this rate and `cap` frames per second.
    pub fn capped(self, cap: f64) -> Self {
        if cap < self.per_second() {
            Self {
                num: (cap * 1000.0).round() as u32,
                den: 1000,
            }
        } else {
            self
        }
    }
}

/// What a file holds.
#[derive(Debug, PartialEq)]
pub struct MediaInfo {
    /// The moving picture, if the file has one. Cover art in a music file is not one.
    pub video: Option<VideoInfo>,
    pub has_audio: bool,
    /// Length in seconds, when the file states it.
    pub duration: Option<f64>,
    /// Artist and title from the tags of the file, when it has them.
    pub title: Option<String>,
    /// Why the file is nothing to play, where `ffprobe` read it and it is no media all the
    /// same: a picture, text, a list of other files, or junk under the name of music.
    pub not_media: Option<&'static str>,
}

impl MediaInfo {
    /// Why there is no sound in the file to play, if there is none.
    pub fn no_sound(&self) -> Option<&'static str> {
        self.not_media
            .or((!self.has_audio).then_some("there is no sound in it"))
    }

    /// Why there is nothing in the file to play, neither sound nor a moving picture, if
    /// there is nothing.
    pub fn nothing_to_play(&self) -> Option<&'static str> {
        let neither = self.video.is_none() && !self.has_audio;
        self.not_media
            .or(neither.then_some("there is no video or sound in it"))
    }
}

#[derive(Debug, PartialEq)]
pub struct VideoInfo {
    /// Display width over height, with non-square source pixels accounted for.
    pub aspect: f64,
    pub rate: FrameRate,
}

pub fn probe(path: &Path) -> Result<MediaInfo> {
    let video = ffprobe(
        path,
        "v:0",
        "stream=width,height,sample_aspect_ratio,r_frame_rate,avg_frame_rate\
         :stream_disposition=attached_pic:format=format_name,probe_score,duration\
         :format_tags=title,artist",
        false,
    )?;
    // Ogg files keep their tags on the stream rather than on the file.
    let audio = ffprobe(
        path,
        "a:0",
        "stream=codec_type:stream_tags=title,artist",
        false,
    )?;
    Ok(parse_probe(&video, &audio))
}

/// What a file holds for a player of music: whether there is sound in it, how long it is and
/// what it is called. Any picture in it is not looked at, so `video` is always `None`. That
/// takes one run of `ffprobe` where [`probe`] takes two, which counts when a whole playlist
/// is read.
pub fn probe_sound(path: &Path) -> Result<MediaInfo> {
    let found = ffprobe(
        path,
        "a:0",
        "stream=codec_type:stream_tags=title,artist:format=format_name,probe_score,duration\
         :format_tags=title,artist",
        true,
    )?;
    let (stream, file) = split_sections(&found);
    Ok(parse_probe(&file, &stream))
}

/// Why the file at `path` has no sound to play, if it has none. This reads the file.
pub fn no_sound_in(path: &Path) -> Option<String> {
    match probe_sound(path) {
        Ok(info) => info.no_sound().map(str::to_string),
        Err(e) => Some(e.to_string()),
    }
}

/// Split what ffprobe printed with its section marks into what it said of the streams and
/// what it said of the file as a whole. Both have a title to give, and which of the two a
/// line belongs to shows only by the marks around it.
fn split_sections(found: &str) -> (String, String) {
    let (mut streams, mut file) = (String::new(), String::new());
    let mut of_file = false;
    for line in found.lines() {
        match line.trim() {
            "[FORMAT]" => of_file = true,
            "[/FORMAT]" => of_file = false,
            "[STREAM]" | "[/STREAM]" => {}
            _ => {
                let part = if of_file { &mut file } else { &mut streams };
                part.push_str(line);
                part.push('\n');
            }
        }
    }
    (streams, file)
}

/// Read ffprobe's `key=value` lines: `video` about the first video stream and the file as a
/// whole, `audio` about the first audio stream.
fn parse_probe(video: &str, audio: &str) -> MediaInfo {
    let field = |text: &'_ str, name: &str| -> Option<String> {
        text.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            // Tag names come in whatever case the file's format uses.
            key.eq_ignore_ascii_case(name)
                .then(|| value.trim().to_string())
        })
    };
    let tag = |name: &str| {
        let key = format!("TAG:{name}");
        field(video, &key)
            .or_else(|| field(audio, &key))
            .filter(|value| !value.is_empty())
    };

    let title = match (tag("artist"), tag("title")) {
        // Titles of downloaded files often name the artist already.
        (Some(artist), Some(title))
            if !title.to_lowercase().starts_with(&artist.to_lowercase()) =>
        {
            Some(format!("{artist} - {title}"))
        }
        (_, title) => title,
    };
    let has_audio = field(audio, "codec_type").as_deref() == Some("audio");
    let duration = field(video, "duration")
        .and_then(|duration| duration.parse::<f64>().ok())
        .filter(|duration| duration.is_finite() && *duration > 0.0);
    let format = field(video, "format_name").unwrap_or_default();
    let score = field(video, "probe_score").and_then(|score| score.parse::<u32>().ok());
    // Sound that nothing in the file speaks for, and that has no length either, is junk
    // under the name of music: ffprobe goes by the name where the content says nothing.
    let by_name_alone = has_audio && duration.is_none() && score.is_some_and(|s| s <= NAME_ONLY);
    let not_media = not_media(&format).or(by_name_alone.then_some(JUNK));
    MediaInfo {
        // What ffprobe makes out as a picture in a file of text or in a still is no film.
        video: match not_media {
            Some(_) => None,
            None => parse_video(&|name| field(video, name)),
        },
        has_audio,
        duration,
        title,
        not_media,
    }
}

/// The most that `ffprobe` gives a file, of a hundred, when nothing in it says what it is
/// and only the ending of its name does.
const NAME_ONLY: u32 = 1;

/// What is said of a file that is music by its name and by nothing else.
const JUNK: &str = "only its name says that it is music";

/// The kinds of file, as `ffprobe` names them, that hold one picture that does not move.
/// The ones whose names end in `_pipe` are pictures too: there are dozens of those.
const STILLS: &[&str] = &["image2", "ico"];

/// The kinds of file that hold words: what is said in a film, the words of a song, and
/// plain text drawn as a terminal would draw it. `ffprobe` makes a stream of each.
const WORDS: &[&str] = &[
    "tty",
    "ffmetadata",
    "srt",
    "ass",
    "webvtt",
    "lrc",
    "microdvd",
    "subviewer",
    "subviewer1",
    "sami",
    "realtext",
    "vplayer",
    "mpl2",
    "pjs",
    "stl",
    "jacosub",
    "mpsub",
    "aqtitle",
    "scc",
];

/// The kinds of file that hold a drawing made of letters, as the bulletin boards of old
/// had them. `ffprobe` takes a file for one by nothing but the ending of its name, `.bin`
/// among them, and makes a picture of whatever bytes it holds.
const DRAWN: &[&str] = &["bin", "xbin", "adf", "idf"];

/// The kinds of file that hold no media themselves and name other files or addresses to
/// take it from.
const LISTS: &[&str] = &["hls", "concat", "sdp", "dash", "imf"];

/// What is said of a file in which there is nothing that `ffmpeg` could play.
const NO_MEDIA: &str = "ffmpeg finds no sound or video in it";

/// Why a file of the kind `ffprobe` calls `format` is nothing to play, if it is of a kind
/// that never is. `format` can name several kinds with commas between, where one way of
/// reading does for all of them.
fn not_media(format: &str) -> Option<&'static str> {
    let mut kinds = format.split(',').map(str::trim);
    kinds.find_map(|kind| {
        if STILLS.contains(&kind) || kind.ends_with("_pipe") {
            Some("it is a picture")
        } else if WORDS.contains(&kind) {
            Some("it is text")
        } else if DRAWN.contains(&kind) {
            Some(NO_MEDIA)
        } else if LISTS.contains(&kind) {
            Some("it is a list of other files")
        } else {
            None
        }
    })
}

/// The video stream that `field` describes, unless there is none or it is a still picture
/// attached to the file, such as the cover of an album.
fn parse_video(field: &dyn Fn(&str) -> Option<String>) -> Option<VideoInfo> {
    if field("DISPOSITION:attached_pic").as_deref() == Some("1") {
        return None;
    }
    let width: f64 = field("width")?.parse().ok()?;
    let height: f64 = field("height")?.parse().ok()?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let pixel_aspect = field("sample_aspect_ratio")
        .and_then(|ratio| {
            let (num, den) = ratio.split_once(':')?;
            Some(num.parse::<f64>().ok()? / den.parse::<f64>().ok()?)
        })
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .unwrap_or(1.0);
    let rate = ["r_frame_rate", "avg_frame_rate"]
        .into_iter()
        .find_map(|name| FrameRate::parse(&field(name)?))
        .unwrap_or(FALLBACK_RATE);
    Some(VideoInfo {
        aspect: width * pixel_aspect / height,
        rate,
    })
}

/// Run ffprobe on `path` and return the `key=value` lines it prints for `entries` of the
/// streams picked by `streams`. With `sections`, the lines of each stream and of the file
/// come between marks that tell them apart. Where it fails, the error says why in a few
/// words, without the name of the file.
fn ffprobe(path: &Path, streams: &str, entries: &str, sections: bool) -> Result<String> {
    let format = if sections {
        "default"
    } else {
        "default=noprint_wrappers=1"
    };
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            streams,
            "-show_entries",
            entries,
        ])
        .args(["-of", format, "-i"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run ffprobe ({e}); is ffmpeg installed?"))?;
    if !output.status.success() {
        let printed = String::from_utf8_lossy(&output.stderr);
        return Err(why_unread(&why_unprobed(&printed, path), path).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What ffprobe had against the file at `path`, out of everything it printed. Its last line
/// is its verdict, after whatever the decoders had to say on the way, and starts with the
/// name of the file, which whoever shows this has said already.
fn why_unprobed(printed: &str, path: &Path) -> String {
    let verdict = printed
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("ffprobe could not read it");
    let name = format!("{}: ", path.display());
    let verdict = verdict.strip_prefix(&name).unwrap_or(verdict);
    // ffprobe starts its reasons with a capital letter, and this goes on in mid-sentence.
    let mut letters = verdict.chars();
    match letters.next() {
        Some(first) if !verdict.starts_with("ffprobe") => {
            first.to_lowercase().chain(letters).collect()
        }
        _ => verdict.to_string(),
    }
}

/// The verdicts of ffprobe that come to this: it read the file, and what is in it is no
/// kind of media that it knows. The words differ with what it took the file for by its name.
const NOT_KNOWN: &[&str] = &[
    "invalid data found when processing input",
    "invalid argument",
    "end of file",
    "operation not permitted",
];

/// What to say of the file at `path` where ffprobe's `verdict` on it was that it could not
/// be read. Mostly that means the file is no media at all, and ffprobe's own words for
/// that tell nobody much: a look at how the file begins tells more.
fn why_unread(verdict: &str, path: &Path) -> String {
    if !NOT_KNOWN.contains(&verdict) {
        return verdict.to_string();
    }
    let mut start = [0u8; GLANCE];
    let read = File::open(path).and_then(|mut file| {
        let mut held = 0;
        // A read may give less than there is, and the end of the file is what stops this.
        loop {
            match file.read(&mut start[held..])? {
                0 => break Ok(held),
                count => held += count,
            }
            if held == start.len() {
                break Ok(held);
            }
        }
    });
    match read {
        Ok(0) => "it is empty".into(),
        Ok(held) if is_text(&start[..held]) => "it is text".into(),
        _ => NO_MEDIA.into(),
    }
}

/// How many bytes from the start of a file are looked at to tell whether it is text.
const GLANCE: usize = 4096;

/// Whether `start`, the first bytes of a file, are text: letters in UTF-8, with line
/// breaks and tabs between them and nothing else.
fn is_text(start: &[u8]) -> bool {
    let plain = |byte: &u8| !byte.is_ascii_control() || b"\t\n\r\x0c".contains(byte);
    let letters = match std::str::from_utf8(start) {
        Ok(_) => true,
        // A letter of several bytes may be cut off where the look at the file ends.
        Err(e) => e.error_len().is_none() && start.len() - e.valid_up_to() < 4,
    };
    letters && start.iter().all(plain)
}

/// A picture as plain pixels: row after row from the top, three bytes to a pixel, for red,
/// green and blue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// The longest side a picture is taken to have, in pixels, whatever is asked for. Past this,
/// what came down the pipe is not believed.
const PICTURE_SIDE: u32 = 8192;

/// The stream of the file at `path` that holds the picture which goes with it, such as the
/// cover of an album, by the number `ffmpeg` knows the stream by. `None` if the file holds no
/// such picture. A film is not one.
pub fn probe_cover(path: &Path) -> Result<Option<u32>> {
    let found = ffprobe(
        path,
        "v",
        "stream=index:stream_disposition=attached_pic:stream_tags=comment",
        true,
    )?;
    Ok(parse_cover(&found))
}

/// Pick the stream that holds the cover out of what ffprobe printed of the pictures in a
/// file, each between its marks. A file can hold several: the front of the cover, the back
/// of it, the band. The one that says it is the front is taken, else the first.
fn parse_cover(found: &str) -> Option<u32> {
    let mut first = None;
    let (mut index, mut attached, mut front) = (None, false, false);
    for line in found.lines() {
        match line.trim() {
            "[STREAM]" => (index, attached, front) = (None, false, false),
            "[/STREAM]" => {
                if let (Some(index), true) = (index, attached) {
                    if front {
                        return Some(index);
                    }
                    first.get_or_insert(index);
                }
            }
            line => {
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                // Tag names come in whatever case the file's format uses.
                if key == "index" {
                    index = value.trim().parse().ok();
                } else if key == "DISPOSITION:attached_pic" {
                    attached = value.trim() == "1";
                } else if key.eq_ignore_ascii_case("TAG:comment") {
                    front = value.to_lowercase().contains("front");
                }
            }
        }
    }
    first
}

/// Read a picture out of the file at `path`, made smaller if it has to be so that neither
/// side is longer than `side` pixels. `stream` names the stream of the file that holds it,
/// as [`probe_cover`] gives it. With `None` the file is a picture itself.
pub fn read_picture(path: &Path, stream: Option<u32>, side: u32) -> Result<Picture> {
    read_picture_from(&Input::file(path), stream, side)
}

/// Read a picture out of `input`, as [`read_picture`] reads one out of a file. A picture on
/// the net is read this way: the one that stands for a video at its site.
pub fn read_picture_from(input: &Input, stream: Option<u32>, side: u32) -> Result<Picture> {
    let map = stream.map_or("0:v:0".to_string(), |stream| format!("0:{stream}"));
    // A picture is never made bigger here, and keeps its shape. Each pixel of the smaller
    // one is the average of those it stands for, which is what keeps a cover of three
    // thousand pixels a side from coming out speckled.
    let filter = format!(
        "scale=w='min({side},iw)':h='min({side},ih)'\
         :force_original_aspect_ratio=decrease:flags=area"
    );
    let mut command = ffmpeg_reading(input, 0.0);
    command.args(["-map", &map, "-frames:v", "1", "-an", "-sn", "-vf", &filter]);
    // The plainest form ffmpeg can write a picture in says how big it is, and then gives
    // the pixels as they are.
    command.args(["-f", "image2pipe", "-c:v", "ppm", "-"]);
    let (mut child, pixels) = spawn_piped(command)?;
    let limit = 64 + u64::from(side) * u64::from(side) * 3;
    let mut found = Vec::new();
    let read = pixels.take(limit).read_to_end(&mut found);
    let _ = child.kill();
    let _ = child.wait();
    read?;
    parse_ppm(&found).ok_or_else(|| "ffmpeg found no picture to read".into())
}

/// Read a picture in the form `ffmpeg` was asked to write it in: the letters `P6`, then the
/// width, the height and the most that a part of a pixel can be, as numbers in text, then
/// one byte of white space and the pixels.
fn parse_ppm(found: &[u8]) -> Option<Picture> {
    /// The number at the start of `text`, after the white space before it, and the rest.
    fn number(text: &[u8]) -> Option<(u32, &[u8])> {
        let start = text.iter().position(|byte| !byte.is_ascii_whitespace())?;
        let digits = text[start..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        // White space has to come first, and a number this long is no size of a picture.
        if start == 0 || digits == 0 || digits > 6 {
            return None;
        }
        let end = start + digits;
        let number = std::str::from_utf8(&text[start..end]).ok()?.parse().ok()?;
        Some((number, &text[end..]))
    }

    let rest = found.strip_prefix(b"P6")?;
    let (width, rest) = number(rest)?;
    let (height, rest) = number(rest)?;
    let (most, rest) = number(rest)?;
    let (space, pixels) = rest.split_first()?;
    let sides = 1..=PICTURE_SIDE;
    if !space.is_ascii_whitespace()
        || most != 255
        || !sides.contains(&width)
        || !sides.contains(&height)
    {
        return None;
    }
    let bytes = width as usize * height as usize * 3;
    Some(Picture {
        width,
        height,
        rgb: pixels.get(..bytes)?.to_vec(),
    })
}

/// An `ffmpeg` process that decodes, scales and delivers RGBA frames at a constant rate.
pub struct VideoPipe {
    child: Child,
    frames: ChildStdout,
}

impl VideoPipe {
    /// Decode `path` from `start` seconds, as `width` x `height` RGBA frames at `rate`.
    pub fn spawn(
        path: &Path,
        start: f64,
        width: u32,
        height: u32,
        rate: FrameRate,
    ) -> Result<Self> {
        // `fps` comes first so that frames it discards are never scaled.
        let filter = format!(
            "fps={}/{},scale={width}:{height}:flags=bicubic,setsar=1",
            rate.num, rate.den
        );
        let mut command = ffmpeg_reading(&Input::file(path), start);
        command.args(["-map", "0:v:0", "-an", "-sn", "-vf", &filter]);
        command.args(["-pix_fmt", "rgba", "-f", "rawvideo", "-"]);
        let (child, frames) = spawn_piped(command)?;
        // A larger pipe is an optimisation only, so a refusal is ignored.
        // SAFETY: fcntl on a descriptor this function owns.
        unsafe { libc::fcntl(frames.as_raw_fd(), libc::F_SETPIPE_SZ, PIPE_BYTES) };
        Ok(Self { child, frames })
    }

    /// Fill `frame` with the next frame. Returns `false` at the end of the stream.
    pub fn read_frame(&mut self, frame: &mut [u8]) -> io::Result<bool> {
        match self.frames.read_exact(frame) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
            Err(e) => Err(e),
        }
    }
}

impl Drop for VideoPipe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Something for `ffmpeg` to read: a file on disk, or a stream on the net.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    from: OsString,
    /// What to say when asking for a stream on the net: names, and what goes with each.
    /// A file has none.
    headers: Vec<(String, String)>,
    far: bool,
}

/// How long `ffmpeg` waits for a stream on the net to give more before it takes the
/// connection for dead, in millionths of a second, and the longest it waits before it tries
/// to connect again, in seconds.
const STREAM_WAIT: &str = "20000000";
const RECONNECT_WAIT: &str = "10";

impl Input {
    /// The file at `path`. The path has to be whole, from the root down: `ffmpeg` reads
    /// some names that are not as options, and some as addresses in a notation of its own.
    pub fn file(path: &Path) -> Self {
        Self {
            from: path.as_os_str().to_os_string(),
            headers: Vec::new(),
            far: false,
        }
    }

    /// The stream at the address `url`, asked for with `headers`. `None` unless `url` is
    /// an address of the web and nothing else: it comes from the net by way of another
    /// program, and `ffmpeg` would read a file or run a filter as readily if it were
    /// handed the name of one. A header that could not be sent as one line is left out.
    pub fn stream(url: &str, headers: &[(String, String)]) -> Option<Self> {
        let web = url.starts_with("https://") || url.starts_with("http://");
        let plain = |text: &str| !text.chars().any(|letter| letter.is_control());
        if !web || !plain(url) || url.contains(char::is_whitespace) {
            return None;
        }
        let sendable = |(name, value): &&(String, String)| {
            let named = !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
            named && plain(value)
        };
        Some(Self {
            from: url.into(),
            headers: headers.iter().filter(sendable).cloned().collect(),
            far: true,
        })
    }

    /// The options that go before `-i` when `ffmpeg` or `ffprobe` reads this.
    fn options(&self) -> Vec<OsString> {
        if !self.far {
            return Vec::new();
        }
        let mut options: Vec<OsString> = Vec::new();
        let mut rest = String::new();
        for (name, value) in &self.headers {
            if name.eq_ignore_ascii_case("user-agent") {
                options.extend(["-user_agent".into(), value.into()]);
            } else {
                rest += &format!("{name}: {value}\r\n");
            }
        }
        if !rest.is_empty() {
            options.extend(["-headers".into(), rest.into()]);
        }
        // A connection that drops in the middle of a long stream is made again from
        // where it stood, and one that goes quiet for good is given up, where ffmpeg
        // would otherwise wait on it for ever.
        let steady = [
            ("-reconnect", "1"),
            ("-reconnect_streamed", "1"),
            ("-reconnect_on_network_error", "1"),
            ("-reconnect_delay_max", RECONNECT_WAIT),
            ("-rw_timeout", STREAM_WAIT),
        ];
        for (option, value) in steady {
            options.extend([option.into(), value.into()]);
        }
        options
    }

    fn from(&self) -> &OsStr {
        &self.from
    }
}

/// An `ffmpeg` process that decodes the first audio stream of a file to raw samples:
/// interleaved stereo, 32-bit little-endian floats.
pub struct PcmPipe {
    child: Child,
    samples: Option<ChildStdout>,
}

impl PcmPipe {
    /// Decode the sound of `input` from `start` seconds, resampled to `rate` Hz.
    pub fn spawn(input: &Input, start: f64, rate: u32) -> Result<Self> {
        let mut command = ffmpeg_reading(input, start);
        // Downstream, a count of samples stands in for time, so the stream must have no holes.
        // `first_pts=0` pads or trims the beginning so that the first sample is the sound at
        // `start`, and `async=1` fills gaps with silence.
        command.args(["-map", "0:a:0", "-af", "aresample=async=1:first_pts=0"]);
        command.args(["-ar", &rate.to_string(), "-ac", "2", "-f", "f32le", "-"]);
        let (child, samples) = spawn_piped(command)?;
        Ok(Self {
            child,
            samples: Some(samples),
        })
    }

    /// The decoded samples. They can be taken once, for another thread to read while this value
    /// stays behind to stop the decoder.
    pub fn take_samples(&mut self) -> Option<ChildStdout> {
        self.samples.take()
    }

    /// Stop decoding. Whoever is reading the samples sees the end of the stream.
    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for PcmPipe {
    fn drop(&mut self) {
        self.stop();
    }
}

/// An `ffmpeg` command that reads `input` from `start` seconds, prints nothing but errors and
/// leaves the keyboard alone.
fn ffmpeg_reading(input: &Input, start: f64) -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(["-v", "error", "-nostdin"]);
    command.args(input.options());
    if start > 0.0 {
        command.args(["-ss", &format!("{start:.6}")]);
    }
    command.arg("-i").arg(input.from());
    command
}

/// Start `command` with its output on a pipe, tied to the life of this process.
fn spawn_piped(mut command: Command) -> Result<(Child, ChildStdout)> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    die_with_parent(&mut command);
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot run ffmpeg ({e}); is it installed?"))?;
    let output = child.stdout.take().expect("stdout was piped");
    Ok((child, output))
}

/// Have the kernel end the child when this process dies, however it dies, so that no orphan
/// keeps decoding. It is ended outright, and not asked to end: `ffmpeg` takes a request to
/// end only between two things it does, and looking up the name of a machine on the net is
/// one thing. One that was asked while it did that was still there five seconds later.
///
/// The kernel tells a child of a death that comes after the child has asked to be told. A
/// child that is started as this process ends asks too late: by then nobody is left to die.
/// Children are started from threads that go on while the program ends, so that does
/// happen. Such a child finds out by looking who its parent is, and goes no further.
pub(crate) fn die_with_parent(command: &mut Command) {
    // SAFETY: asking for the number of this process cannot fail, and changes nothing.
    let parent = unsafe { libc::getpid() };
    // SAFETY: the closure runs between fork and exec, and makes two system calls that may
    // be made there.
    unsafe {
        command.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

/// Files made for tests: pictures, and music with a picture in it. They need `ffmpeg`.
#[cfg(test)]
pub(crate) mod testing {
    use super::Picture;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    /// Run `ffmpeg` with these arguments. The test ends here if it does not do as told.
    fn ffmpeg(arguments: &[&std::ffi::OsStr]) {
        let status = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-y"])
            .args(arguments)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("ffmpeg is there to run");
        assert!(
            status.success(),
            "ffmpeg could not make a file for the test"
        );
    }

    /// Write `picture` to a file in the plainest form there is, which `ffmpeg` reads.
    fn ppm(path: &Path, picture: &Picture) {
        fs::create_dir_all(path.parent().expect("a file is in a folder")).expect("a folder");
        let mut bytes = format!("P6\n{} {}\n255\n", picture.width, picture.height).into_bytes();
        bytes.extend(&picture.rgb);
        fs::write(path, bytes).expect("a file");
    }

    /// Write `picture` to the file at `path`, in the form the name of the file asks for.
    /// It has to be one that loses nothing, such as PNG, to be read back as it was.
    pub fn picture_file(path: &Path, picture: &Picture) {
        let plain = path.with_extension("ppm");
        ppm(&plain, picture);
        ffmpeg(&["-i".as_ref(), plain.as_ref(), path.as_ref()]);
        fs::remove_file(plain).expect("the file is still there");
    }

    /// Make a FLAC file at `path` that holds a tenth of a second of silence, and `cover`
    /// as the picture that goes with it, if there is one. Returns the path.
    pub fn flac(path: &Path, cover: Option<&Picture>) -> PathBuf {
        // A WAV file with nothing in it but its header and the silence.
        let wav = path.with_extension("wav");
        let samples = 800u32;
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend((36 + samples * 2).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        // 16 bytes of format: plain samples, one channel, 8000 a second, 16 bits each.
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(8000u32.to_le_bytes());
        bytes.extend(16000u32.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend((samples * 2).to_le_bytes());
        bytes.resize(bytes.len() + samples as usize * 2, 0);
        fs::create_dir_all(path.parent().expect("a file is in a folder")).expect("a folder");
        fs::write(&wav, bytes).expect("a file");

        match cover {
            Some(cover) => {
                let plain = path.with_extension("ppm");
                ppm(&plain, cover);
                let arguments: [&std::ffi::OsStr; 15] = [
                    "-i".as_ref(),
                    wav.as_ref(),
                    "-i".as_ref(),
                    plain.as_ref(),
                    "-map".as_ref(),
                    "0:a".as_ref(),
                    "-map".as_ref(),
                    "1:v".as_ref(),
                    "-c:a".as_ref(),
                    "flac".as_ref(),
                    "-c:v".as_ref(),
                    "png".as_ref(),
                    "-disposition:v".as_ref(),
                    "attached_pic".as_ref(),
                    path.as_ref(),
                ];
                ffmpeg(&arguments);
                fs::remove_file(plain).expect("the file is still there");
            }
            None => ffmpeg(&["-i".as_ref(), wav.as_ref(), path.as_ref()]),
        }
        fs::remove_file(wav).expect("the file is still there");
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(name: &str, value: &str) -> (String, String) {
        (name.to_string(), value.to_string())
    }

    #[test]
    fn a_stream_is_read_from_an_address_of_the_web_and_from_nothing_else() {
        for url in [
            "https://rr2---sn.googlevideo.com/videoplayback?expire=1&id=o-AD",
            "http://example.com/stream",
            "https://manifest.googlevideo.com/api/manifest/hls_playlist/expire/1/x.m3u8",
        ] {
            assert!(Input::stream(url, &[]).is_some(), "{url}");
        }
        // What ffmpeg would read as readily, if it were handed it: a file, several files
        // one after another, what is typed, a filter that makes sound up, an option.
        for url in [
            "/etc/passwd",
            "file:///etc/passwd",
            "concat:/etc/passwd|/etc/hosts",
            "pipe:0",
            "lavfi:anullsrc",
            "-i",
            "",
            "ftp://example.com/a.mp3",
            "rtmp://example.com/live",
            "HTTPS://example.com/a",
            " https://example.com/a",
            "https://example.com/a b",
            "https://example.com/a\nb",
            "https://example.com/a\u{0}",
        ] {
            assert_eq!(Input::stream(url, &[]), None, "{url:?}");
        }
    }

    #[test]
    fn a_stream_is_asked_for_with_its_headers_and_a_file_with_none() {
        let headers = [
            header("User-Agent", "Mozilla/5.0 (X11; Linux)"),
            header("Accept", "*/*"),
            header("Accept-Language", "en-us,en;q=0.5"),
            // What could not be sent as one line, or would bring another along with it.
            header("Evil", "one\r\nX-Other: two"),
            header("Two Words", "x"),
            header("Colon:", "x"),
            header("", "x"),
        ];
        let stream = Input::stream("https://example.com/s?a=1&b=2", &headers).unwrap();
        let options: Vec<String> = stream
            .options()
            .iter()
            .map(|option| option.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            options,
            [
                "-user_agent",
                "Mozilla/5.0 (X11; Linux)",
                "-headers",
                "Accept: */*\r\nAccept-Language: en-us,en;q=0.5\r\n",
                "-reconnect",
                "1",
                "-reconnect_streamed",
                "1",
                "-reconnect_on_network_error",
                "1",
                "-reconnect_delay_max",
                "10",
                "-rw_timeout",
                "20000000",
            ]
        );
        // They go before the place to start at and before the stream itself: ffmpeg
        // takes an option for the input that follows it.
        let command = ffmpeg_reading(&stream, 12.5);
        let said: Vec<String> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert_eq!(said[..3], ["-v", "error", "-nostdin"]);
        assert_eq!(said[3..17], options[..]);
        assert_eq!(
            said[17..],
            ["-ss", "12.500000", "-i", "https://example.com/s?a=1&b=2"]
        );
        // With no headers given, none are sent, and the connection is held on to still.
        let bare = Input::stream("https://example.com/s", &[]).unwrap();
        assert_eq!(bare.options().len(), 10);
        assert_eq!(bare.options()[0], "-reconnect");

        let file = Input::file(Path::new("/music/a song.flac"));
        assert!(file.options().is_empty());
        let command = ffmpeg_reading(&file, 0.0);
        let said: Vec<_> = command.get_args().collect();
        assert_eq!(
            said,
            ["-v", "error", "-nostdin", "-i", "/music/a song.flac"]
        );
    }

    #[test]
    fn frame_rate_parses_ffprobe_rationals() {
        assert_eq!(
            FrameRate::parse("60/1"),
            Some(FrameRate { num: 60, den: 1 })
        );
        let ntsc = FrameRate::parse("30000/1001\n").expect("valid rate");
        assert!((ntsc.per_second() - 29.97).abs() < 0.001);
    }

    #[test]
    fn frame_rate_rejects_unusable_values() {
        assert_eq!(FrameRate::parse("0/0"), None);
        assert_eq!(FrameRate::parse("90000/1"), None);
        assert_eq!(FrameRate::parse("N/A"), None);
        assert_eq!(FrameRate::parse("60"), None);
    }

    #[test]
    fn cap_lowers_but_never_raises_the_rate() {
        let source = FrameRate { num: 60, den: 1 };
        assert_eq!(source.capped(24.0).per_second(), 24.0);
        assert_eq!(source.capped(120.0), source);
    }

    const AUDIO: &str = "codec_type=audio\n";

    #[test]
    fn probe_output_becomes_media_info() {
        let video = "width=1920\nheight=1080\nsample_aspect_ratio=1:1\nr_frame_rate=60/1\n\
                     avg_frame_rate=60/1\nDISPOSITION:attached_pic=0\nduration=36.421000\n\
                     TAG:title=Welcome to evildojo\nTAG:ARTIST=darkmage of evildojo\n";
        let info = parse_probe(video, AUDIO);
        let picture = info.video.expect("a video stream");
        assert!((picture.aspect - 16.0 / 9.0).abs() < 1e-9);
        assert_eq!(picture.rate, FrameRate { num: 60, den: 1 });
        assert!(info.has_audio);
        assert_eq!(info.duration, Some(36.421));
        assert_eq!(
            info.title.as_deref(),
            Some("darkmage of evildojo - Welcome to evildojo")
        );
    }

    #[test]
    fn anamorphic_pixels_widen_the_aspect() {
        let video = "width=720\nheight=576\nsample_aspect_ratio=16:15\nr_frame_rate=25/1\n";
        let picture = parse_probe(video, "").video.expect("a video stream");
        assert!(
            (picture.aspect - 4.0 / 3.0).abs() < 1e-9,
            "aspect {}",
            picture.aspect
        );
    }

    #[test]
    fn unusable_rate_falls_back_to_the_average_then_the_default() {
        let average = "width=640\nheight=480\nsample_aspect_ratio=N/A\nr_frame_rate=90000/1\navg_frame_rate=24/1\n";
        assert_eq!(
            parse_probe(average, "").video.expect("a video stream").rate,
            FrameRate { num: 24, den: 1 }
        );
        let neither = "width=640\nheight=480\nr_frame_rate=0/0\navg_frame_rate=0/0\n";
        assert_eq!(
            parse_probe(neither, "").video.expect("a video stream").rate,
            FALLBACK_RATE
        );
    }

    #[test]
    fn a_music_file_has_sound_and_no_picture() {
        let info = parse_probe("duration=246.373333\nTAG:TITLE=Voodoo People\n", AUDIO);
        assert_eq!(info.video, None);
        assert!(info.has_audio);
        assert_eq!(info.duration, Some(246.373333));
        assert_eq!(info.title.as_deref(), Some("Voodoo People"));
    }

    #[test]
    fn cover_art_is_not_a_video() {
        let cover = "width=489\nheight=489\nsample_aspect_ratio=1:1\nr_frame_rate=90000/1\n\
                     avg_frame_rate=0/0\nDISPOSITION:attached_pic=1\nduration=233.665306\n";
        let info = parse_probe(cover, AUDIO);
        assert_eq!(info.video, None);
        assert!(info.has_audio);
    }

    #[test]
    fn a_title_that_names_its_artist_is_left_alone() {
        let tags = "TAG:title=$UICIDEBOY$ - ANTARCTICA (Lyric Video)\nTAG:artist=$uicideboy$\n";
        assert_eq!(
            parse_probe(tags, AUDIO).title.as_deref(),
            Some("$UICIDEBOY$ - ANTARCTICA (Lyric Video)")
        );
    }

    #[test]
    fn tags_on_the_audio_stream_count_too() {
        let info = parse_probe(
            "duration=0.845063\n",
            "codec_type=audio\nTAG:TITLE=Success\n",
        );
        assert_eq!(info.title.as_deref(), Some("Success"));
    }

    #[test]
    fn one_run_of_ffprobe_tells_the_stream_from_the_file() {
        // What ffprobe prints for an Ogg file whose tags sit on the stream, with a title on
        // the file as well.
        let found = "[STREAM]\ncodec_type=audio\nTAG:title=On the stream\n\
                     TAG:ARTIST=Someone\n[/STREAM]\n[FORMAT]\nduration=246.373333\n\
                     TAG:TITLE=On the file\n[/FORMAT]\n";
        let (stream, file) = split_sections(found);
        assert_eq!(
            stream,
            "codec_type=audio\nTAG:title=On the stream\nTAG:ARTIST=Someone\n"
        );
        assert_eq!(file, "duration=246.373333\nTAG:TITLE=On the file\n");
        // The file's own title wins, as it does with two runs.
        let info = parse_probe(&file, &stream);
        assert!(info.has_audio);
        assert_eq!(info.video, None);
        assert_eq!(info.duration, Some(246.373333));
        assert_eq!(info.title.as_deref(), Some("Someone - On the file"));
    }

    #[test]
    fn a_picture_has_no_sound_section_at_all() {
        // What ffprobe prints for a JPEG when asked for its first audio stream.
        let (stream, file) = split_sections("[FORMAT]\nduration=0.040000\n[/FORMAT]\n");
        assert_eq!(stream, "");
        let info = parse_probe(&file, &stream);
        assert!(!info.has_audio);
        assert_eq!(info.title, None);
    }

    #[test]
    fn a_file_with_nothing_to_play_says_so() {
        let info = parse_probe("duration=N/A\n", "");
        assert_eq!(
            info,
            MediaInfo {
                video: None,
                has_audio: false,
                duration: None,
                title: None,
                not_media: None,
            }
        );
        assert_eq!(info.no_sound(), Some("there is no sound in it"));
        assert_eq!(
            info.nothing_to_play(),
            Some("there is no video or sound in it")
        );
    }

    #[test]
    fn a_picture_that_does_not_move_is_no_film() {
        // What ffprobe prints of a PNG, of a JPEG and of an SVG: a stream of video each.
        for format in ["png_pipe", "jpeg_pipe", "image2", "ico"] {
            let still = format!(
                "width=640\nheight=480\nsample_aspect_ratio=1:1\nr_frame_rate=25/1\n\
                 avg_frame_rate=25/1\nDISPOSITION:attached_pic=0\nformat_name={format}\n\
                 probe_score=99\nduration=N/A\n"
            );
            let info = parse_probe(&still, "");
            assert_eq!(info.video, None, "{format}");
            assert_eq!(info.not_media, Some("it is a picture"), "{format}");
            assert_eq!(info.nothing_to_play(), Some("it is a picture"));
            assert_eq!(info.no_sound(), Some("it is a picture"));
        }
        // A picture that moves is one, and so is a film in a file of several kinds at once.
        for format in ["gif", "apng", "matroska,webm", "mov,mp4,m4a,3gp,3g2,mj2"] {
            let moving = format!(
                "width=640\nheight=480\nr_frame_rate=25/1\nformat_name={format}\n\
                 probe_score=100\nduration=1.000000\n"
            );
            let info = parse_probe(&moving, "");
            assert!(info.video.is_some(), "{format}");
            assert_eq!(info.nothing_to_play(), None, "{format}");
            assert_eq!(info.no_sound(), Some("there is no sound in it"));
        }
    }

    #[test]
    fn text_and_lists_of_other_files_are_nothing_to_play() {
        // Text that ffprobe draws as a terminal would: it makes a stream of video of it.
        let drawn = "width=640\nheight=400\nr_frame_rate=25/1\nformat_name=tty\n\
                     probe_score=50\nduration=N/A\n";
        let info = parse_probe(drawn, "");
        assert_eq!(info.video, None);
        assert_eq!(info.nothing_to_play(), Some("it is text"));
        for words in ["srt", "lrc", "ass", "webvtt", "ffmetadata"] {
            let info = parse_probe(&format!("format_name={words}\nprobe_score=50\n"), "");
            assert_eq!(info.not_media, Some("it is text"), "{words}");
        }
        // A drawing in letters, which is what ffprobe takes any file called `.bin` for.
        let drawn = "width=640\nheight=400\nr_frame_rate=25/1\nformat_name=bin\n\
                     probe_score=50\nduration=N/A\n";
        let info = parse_probe(drawn, "");
        assert_eq!(info.video, None);
        assert_eq!(info.nothing_to_play(), Some(NO_MEDIA));
        // A file that names other files to take the sound from, whatever it says is in
        // those.
        for list in ["hls", "concat", "sdp", "dash"] {
            let info = parse_probe(
                &format!("format_name={list}\nprobe_score=100\nduration=10.000000\n"),
                AUDIO,
            );
            assert_eq!(
                info.no_sound(),
                Some("it is a list of other files"),
                "{list}"
            );
            assert_eq!(info.nothing_to_play(), Some("it is a list of other files"));
        }
        assert_eq!(not_media("mp3"), None);
        assert_eq!(not_media(""), None);
        assert_eq!(not_media("pipe"), None);
    }

    #[test]
    fn sound_that_only_the_name_of_a_file_speaks_for_is_junk() {
        // What ffprobe prints of random bytes in a file whose name ends in `.mp3`.
        let junk = "format_name=mp3\nprobe_score=1\nduration=N/A\n";
        let info = parse_probe(junk, AUDIO);
        assert!(info.has_audio);
        assert_eq!(info.no_sound(), Some(JUNK));
        assert_eq!(info.nothing_to_play(), Some(JUNK));
        // A length is something the file says of itself, and so is anything that makes
        // ffprobe surer than a name does.
        let short = "format_name=mp3\nprobe_score=1\nduration=0.078000\n";
        assert_eq!(parse_probe(short, AUDIO).no_sound(), None);
        let endless = "format_name=mp3\nprobe_score=25\nduration=N/A\n";
        assert_eq!(parse_probe(endless, AUDIO).no_sound(), None);
        // With no word of how sure it was, nothing is held against the file.
        assert_eq!(parse_probe("format_name=mp3\n", AUDIO).no_sound(), None);
    }

    #[test]
    fn of_all_ffprobe_prints_its_verdict_is_kept() {
        let path = Path::new("/m/loose/broken.mp3");
        let printed = "[mp3 @ 0x564a9f52adc0] Failed to read frame size: Could not seek to \
                       1041.\n/m/loose/broken.mp3: Invalid argument\n";
        assert_eq!(why_unprobed(printed, path), "invalid argument");
        assert_eq!(
            why_unprobed(
                "/m/loose/broken.mp3: Invalid data found when processing input",
                path
            ),
            "invalid data found when processing input"
        );
        // Something that is not about this file at all is passed on as it is.
        assert_eq!(
            why_unprobed("cannot run ffprobe (not found); is ffmpeg installed?", path),
            "cannot run ffprobe (not found); is ffmpeg installed?"
        );
        assert_eq!(why_unprobed("\n", path), "ffprobe could not read it");
    }

    #[test]
    fn text_is_told_by_how_a_file_begins() {
        assert!(is_text(b"# Roadmap\n\nWhere this is going.\r\n\ttabbed\n"));
        assert!(is_text("caf\u{e9} \u{266b} \u{1f3b5}".as_bytes()));
        assert!(is_text(b""));
        // A letter of several bytes that the look at the file cut off.
        let cut = "na\u{ef}ve \u{266b}".as_bytes();
        assert!(is_text(&cut[..cut.len() - 1]));
        assert!(is_text(&cut[..cut.len() - 2]));
        // What a file of sound begins with, and other things that are no letters.
        assert!(!is_text(b"ID3\x04\x00\x00\x00\x00\x00\x23"));
        assert!(!is_text(b"\xff\xfb\x90\x64"));
        assert!(!is_text(b"\x7fELF\x02\x01\x01"));
        assert!(!is_text(b"text with a \x00 in it"));
        assert!(!is_text(b"\xff\xfeU\x00T\x00F\x00-\x001\x006\x00"));
        assert!(!is_text(b"an escape \x1b[31m sequence"));
    }

    #[test]
    fn a_file_that_ffprobe_could_not_read_is_said_to_be_what_it_is() {
        use crate::library::testing::Scratch;
        let scratch = Scratch::new();
        let words = scratch.written("words.mp3");
        let empty = scratch.file("empty.mp3");
        let bytes = scratch.path().join("bytes.bin");
        std::fs::write(&bytes, [0u8, 159, 146, 150, 0, 1, 2, 3]).unwrap();
        for verdict in NOT_KNOWN {
            assert_eq!(why_unread(verdict, &words), "it is text");
            assert_eq!(why_unread(verdict, &empty), "it is empty");
            assert_eq!(why_unread(verdict, &bytes), NO_MEDIA);
            // A file that has gone since ffprobe looked at it.
            assert_eq!(why_unread(verdict, &scratch.path().join("gone")), NO_MEDIA);
        }
        // Any other verdict is passed on as it is, and the file is not looked at.
        assert_eq!(
            why_unread("input/output error", &words),
            "input/output error"
        );
        assert_eq!(
            why_unread(
                "cannot run ffprobe (not found); is ffmpeg installed?",
                &words
            ),
            "cannot run ffprobe (not found); is ffmpeg installed?"
        );
    }

    #[test]
    fn a_look_into_a_file_tells_sound_from_everything_else() {
        use crate::library::testing::Scratch;
        let scratch = Scratch::new();
        let song = testing::flac(&scratch.path().join("song.flac"), None);
        assert_eq!(no_sound_in(&song), None);
        // Sound under a name that says nothing of it, and under one that says something
        // else.
        let unnamed = scratch.path().join("song");
        std::fs::copy(&song, &unnamed).unwrap();
        assert_eq!(no_sound_in(&unnamed), None);
        let misnamed = scratch.path().join("song.txt");
        std::fs::copy(&song, &misnamed).unwrap();
        assert_eq!(no_sound_in(&misnamed), None);

        let picture = scratch.path().join("cover.png");
        testing::picture_file(&picture, &patchwork(8, 8));
        assert_eq!(no_sound_in(&picture).as_deref(), Some("it is a picture"));
        // A picture under the name of music is a picture still.
        let disguised = scratch.path().join("cover.mp3");
        std::fs::copy(&picture, &disguised).unwrap();
        assert_eq!(no_sound_in(&disguised).as_deref(), Some("it is a picture"));

        let words = scratch.written("notes.txt");
        assert_eq!(no_sound_in(&words).as_deref(), Some("it is text"));
        let words = scratch.written("notes.mp3");
        assert_eq!(no_sound_in(&words).as_deref(), Some("it is text"));

        // Bytes that are nothing at all, under a name that says nothing.
        let bytes = scratch.path().join("bytes");
        std::fs::write(&bytes, [0xAAu8; 65536]).unwrap();
        assert_eq!(no_sound_in(&bytes).as_deref(), Some(NO_MEDIA));
        // And bytes that are no more than noise, under the name of music, and under a
        // name that ffprobe takes for a drawing in letters whatever is in the file.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let noise: Vec<u8> = (0..200_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect();
        let junk = scratch.path().join("junk.mp3");
        std::fs::write(&junk, &noise).unwrap();
        assert!(
            no_sound_in(&junk).is_some(),
            "junk under the name of music was let in"
        );
        let drawn = scratch.path().join("firmware.bin");
        std::fs::write(&drawn, &noise).unwrap();
        assert!(no_sound_in(&drawn).is_some());
        match probe(&drawn) {
            Ok(info) => {
                assert_eq!(info.video, None, "bytes were taken for a film");
                assert!(info.nothing_to_play().is_some());
            }
            // Another ffprobe may have no name for it at all.
            Err(e) => assert_eq!(e.to_string(), NO_MEDIA),
        }

        // The same holds of a film: a picture and text are none, and neither is junk.
        let info = probe(&picture).unwrap();
        assert_eq!(info.nothing_to_play(), Some("it is a picture"));
        assert_eq!(info.video, None);
        assert_eq!(probe(&song).unwrap().nothing_to_play(), None);
        assert_eq!(probe(&words).unwrap_err().to_string(), "it is text");
        assert_eq!(
            probe(&scratch.path().join("gone.mkv"))
                .unwrap_err()
                .to_string(),
            "no such file or directory"
        );
    }

    #[test]
    fn the_cover_is_the_picture_that_says_it_is_the_front() {
        // What ffprobe prints of an MP3 with three pictures in it.
        let three = "[STREAM]\nindex=1\nDISPOSITION:attached_pic=1\nTAG:comment=Other\n\
                     [/STREAM]\n[STREAM]\nindex=2\nDISPOSITION:attached_pic=1\n\
                     TAG:comment=Cover (front)\n[/STREAM]\n[STREAM]\nindex=3\n\
                     DISPOSITION:attached_pic=1\nTAG:comment=Cover (back)\n[/STREAM]\n";
        assert_eq!(parse_cover(three), Some(2));
        // Tag names come in whatever case the format of the file uses.
        let shouted = three.replace("TAG:comment=Cover (front)", "TAG:COMMENT=COVER (FRONT)");
        assert_eq!(parse_cover(&shouted), Some(2));
        // With none that says it is the front, it is the first.
        let unsaid = three.replace("Cover (front)", "Band");
        assert_eq!(parse_cover(&unsaid), Some(1));
        // What an M4A from a film site holds: one picture, and nothing said of it.
        let one = "[STREAM]\nindex=1\nDISPOSITION:attached_pic=1\n[/STREAM]\n";
        assert_eq!(parse_cover(one), Some(1));
    }

    #[test]
    fn a_film_is_no_cover() {
        let film = "[STREAM]\nindex=0\nDISPOSITION:attached_pic=0\n[/STREAM]\n";
        assert_eq!(parse_cover(film), None);
        // A film with a cover of its own after it, as a Matroska file can have.
        let with_cover =
            format!("{film}[STREAM]\nindex=2\nDISPOSITION:attached_pic=1\n[/STREAM]\n");
        assert_eq!(parse_cover(&with_cover), Some(2));
        // A file with no picture in it at all, and one of which ffprobe said nothing clear.
        assert_eq!(parse_cover(""), None);
        assert_eq!(
            parse_cover("[STREAM]\nDISPOSITION:attached_pic=1\n[/STREAM]\n"),
            None
        );
        assert_eq!(
            parse_cover("[STREAM]\nindex=many\nDISPOSITION:attached_pic=1\n[/STREAM]\n"),
            None
        );
    }

    #[test]
    fn a_picture_is_read_in_the_plainest_form_there_is() {
        let found = b"P6\n2 1\n255\n\x01\x02\x03\xff\xfe\xfd";
        let picture = Picture {
            width: 2,
            height: 1,
            rgb: vec![1, 2, 3, 255, 254, 253],
        };
        assert_eq!(parse_ppm(found), Some(picture.clone()));
        // A pixel may begin with a byte that is white space: only one byte of it ends
        // the numbers.
        let spaced = b"P6 2\t1\r\n255\n\n\n\n\xff\xfe\xfd";
        assert_eq!(
            parse_ppm(spaced).map(|picture| picture.rgb),
            Some(vec![b'\n', b'\n', b'\n', 255, 254, 253])
        );
        // What comes after the picture is left.
        let mut more = found.to_vec();
        more.extend(b"P6\n1 1\n255\n\0\0\0");
        assert_eq!(parse_ppm(&more), Some(picture));
    }

    #[test]
    fn what_is_no_picture_or_not_all_of_one_is_not_read() {
        for found in [
            &b""[..],
            b"P6",
            b"P6\n2 1\n255\n\x01\x02\x03\xff\xfe",
            b"P5\n2 1\n255\n\x01\x02\x03\xff\xfe\xfd",
            b"P62 1\n255\n\x01\x02\x03\xff\xfe\xfd",
            b"P6\n2 1\n65535\n\x01\x02\x03\xff\xfe\xfd",
            b"P6\n0 1\n255\n",
            b"P6\n2 0\n255\n",
            b"P6\n-2 1\n255\n\x01\x02\x03\xff\xfe\xfd",
            b"P6\n2 1\n255",
            b"P6\n9999999 1\n255\n\x01\x02\x03",
            b"P6\n8193 1\n255\n\x01\x02\x03",
            b"\x89PNG\r\n",
        ] {
            assert_eq!(
                parse_ppm(found),
                None,
                "{:?}",
                String::from_utf8_lossy(found)
            );
        }
    }

    /// A picture of these sizes with every pixel another colour.
    fn patchwork(width: u32, height: u32) -> Picture {
        let pixels = (0..width * height).flat_map(|at| {
            let (x, y) = (at % width, at / width);
            [
                (x * 37 % 256) as u8,
                (y * 59 % 256) as u8,
                ((x + y) * 23 % 256) as u8,
            ]
        });
        Picture {
            width,
            height,
            rgb: pixels.collect(),
        }
    }

    #[test]
    fn a_picture_comes_out_of_a_file_as_it_went_in() {
        use crate::library::testing::Scratch;
        let scratch = Scratch::new();
        let picture = patchwork(12, 8);
        // In a file of its own.
        let png = scratch.path().join("cover.png");
        testing::picture_file(&png, &picture);
        assert_eq!(
            probe_cover(&png).unwrap(),
            None,
            "a picture is not music with a cover"
        );
        assert_eq!(read_picture(&png, None, 640).unwrap(), picture);
        // Inside a file of music.
        let song = testing::flac(&scratch.path().join("song.flac"), Some(&picture));
        let stream = probe_cover(&song).unwrap().expect("a cover");
        assert_eq!(read_picture(&song, Some(stream), 640).unwrap(), picture);

        // Music with no picture in it has none to give.
        let bare = testing::flac(&scratch.path().join("bare.flac"), None);
        assert_eq!(probe_cover(&bare).unwrap(), None);
        assert!(read_picture(&bare, None, 640).is_err());
        assert!(read_picture(&bare, Some(1), 640).is_err());
        // Nor has a file that is not there, or one that is no file of any kind known.
        let gone = scratch.path().join("gone.flac");
        assert!(probe_cover(&gone).is_err());
        assert!(read_picture(&gone, None, 640).is_err());
        let text = scratch.file("words.png");
        assert!(read_picture(&text, None, 640).is_err());
    }

    #[test]
    fn a_picture_that_is_too_big_is_made_smaller_and_keeps_its_shape() {
        use crate::library::testing::Scratch;
        let scratch = Scratch::new();
        // Each half of it one colour, so that the smaller one can be told to be right.
        let mut picture = Picture {
            width: 60,
            height: 40,
            rgb: [200u8, 40, 90].repeat(60 * 40),
        };
        for pixel in picture.rgb.as_chunks_mut::<3>().0.chunks_mut(60) {
            pixel[30..].fill([10, 220, 130]);
        }
        let png = scratch.path().join("big.png");
        testing::picture_file(&png, &picture);

        let smaller = read_picture(&png, None, 30).unwrap();
        assert_eq!((smaller.width, smaller.height), (30, 20));
        let pixels = smaller.rgb.as_chunks::<3>().0;
        assert_eq!(pixels.len(), 30 * 20);
        let near = |pixel: [u8; 3], colour: [u8; 3]| {
            pixel
                .iter()
                .zip(colour)
                .all(|(part, wanted)| part.abs_diff(wanted) <= 2)
        };
        for row in pixels.chunks(30) {
            assert!(
                row[..15].iter().all(|pixel| near(*pixel, [200, 40, 90])),
                "{row:?}"
            );
            assert!(
                row[15..].iter().all(|pixel| near(*pixel, [10, 220, 130])),
                "{row:?}"
            );
        }
        // The shorter side decides nothing: it is the longer one that is held to the size.
        let smaller = read_picture(&png, None, 45).unwrap();
        assert_eq!((smaller.width, smaller.height), (45, 30));
        // One that is small enough is left as it is, and not made bigger.
        assert_eq!(read_picture(&png, None, 60).unwrap(), picture);
        assert_eq!(read_picture(&png, None, 640).unwrap(), picture);
    }
}
