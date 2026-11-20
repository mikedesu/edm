//! Media input: stream facts from `ffprobe`, raw frames and samples from `ffmpeg` child
//! processes.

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
         :stream_disposition=attached_pic:format=duration:format_tags=title,artist",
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
        "stream=codec_type:stream_tags=title,artist:format=duration:format_tags=title,artist",
        true,
    )?;
    let (stream, file) = split_sections(&found);
    Ok(parse_probe(&file, &stream))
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
    MediaInfo {
        video: parse_video(&|name| field(video, name)),
        has_audio: field(audio, "codec_type").as_deref() == Some("audio"),
        duration: field(video, "duration")
            .and_then(|duration| duration.parse::<f64>().ok())
            .filter(|duration| duration.is_finite() && *duration > 0.0),
        title,
    }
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
/// come between marks that tell them apart.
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
        return Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_string()
            .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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
        let mut command = ffmpeg_reading(path, start);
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

/// An `ffmpeg` process that decodes the first audio stream of a file to raw samples:
/// interleaved stereo, 32-bit little-endian floats.
pub struct PcmPipe {
    child: Child,
    samples: Option<ChildStdout>,
}

impl PcmPipe {
    /// Decode the sound of `path` from `start` seconds, resampled to `rate` Hz.
    pub fn spawn(path: &Path, start: f64, rate: u32) -> Result<Self> {
        let mut command = ffmpeg_reading(path, start);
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

/// An `ffmpeg` command that reads `path` from `start` seconds, prints nothing but errors and
/// leaves the keyboard alone.
fn ffmpeg_reading(path: &Path, start: f64) -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(["-v", "error", "-nostdin"]);
    if start > 0.0 {
        command.args(["-ss", &format!("{start:.6}")]);
    }
    command.arg("-i").arg(path);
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

/// Have the kernel terminate the child when this process dies, however it dies, so that no
/// orphan keeps decoding.
fn die_with_parent(command: &mut Command) {
    // SAFETY: the closure runs between fork and exec and makes one async-signal-safe syscall.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                title: None
            }
        );
    }
}
