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

pub struct MediaInfo {
    /// Display width over height, with non-square source pixels accounted for.
    pub aspect: f64,
    pub rate: FrameRate,
    pub has_audio: bool,
}

pub fn probe(path: &Path) -> Result<MediaInfo> {
    let video = ffprobe(
        path,
        "v:0",
        "stream=width,height,sample_aspect_ratio,r_frame_rate,avg_frame_rate",
    )?;
    let has_audio = ffprobe(path, "a:0", "stream=codec_type")?.contains("codec_type=audio");
    parse_probe(&video, has_audio)
        .ok_or_else(|| format!("{}: no video stream", path.display()).into())
}

/// Read ffprobe's `key=value` lines. `None` if they do not describe a video stream.
fn parse_probe(video: &str, has_audio: bool) -> Option<MediaInfo> {
    let field = |name: &str| {
        video
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
    };
    let width: f64 = field("width")?.parse().ok()?;
    let height: f64 = field("height")?.parse().ok()?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let pixel_aspect = field("sample_aspect_ratio")
        .and_then(|ratio| ratio.split_once(':'))
        .and_then(|(num, den)| Some(num.parse::<f64>().ok()? / den.parse::<f64>().ok()?))
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        .unwrap_or(1.0);
    let rate = ["r_frame_rate", "avg_frame_rate"]
        .into_iter()
        .find_map(|name| FrameRate::parse(field(name)?))
        .unwrap_or(FALLBACK_RATE);
    Some(MediaInfo {
        aspect: width * pixel_aspect / height,
        rate,
        has_audio,
    })
}

fn ffprobe(path: &Path, streams: &str, entries: &str) -> Result<String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            streams,
            "-show_entries",
            entries,
        ])
        .args(["-of", "default=noprint_wrappers=1", "-i"])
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

    #[test]
    fn probe_output_becomes_media_info() {
        let video = "width=1920\nheight=1080\nsample_aspect_ratio=1:1\nr_frame_rate=60/1\n\
                     avg_frame_rate=60/1\n";
        let info = parse_probe(video, true).expect("video stream");
        assert!((info.aspect - 16.0 / 9.0).abs() < 1e-9);
        assert_eq!(info.rate, FrameRate { num: 60, den: 1 });
        assert!(info.has_audio);
    }

    #[test]
    fn anamorphic_pixels_widen_the_aspect() {
        let video = "width=720\nheight=576\nsample_aspect_ratio=16:15\nr_frame_rate=25/1\n";
        let info = parse_probe(video, false).expect("video stream");
        assert!(
            (info.aspect - 4.0 / 3.0).abs() < 1e-9,
            "aspect {}",
            info.aspect
        );
    }

    #[test]
    fn unusable_rate_falls_back_to_the_average_then_the_default() {
        let average = "width=640\nheight=480\nsample_aspect_ratio=N/A\nr_frame_rate=90000/1\navg_frame_rate=24/1\n";
        assert_eq!(
            parse_probe(average, false).expect("video stream").rate,
            FrameRate { num: 24, den: 1 }
        );
        let neither = "width=640\nheight=480\nr_frame_rate=0/0\navg_frame_rate=0/0\n";
        assert_eq!(
            parse_probe(neither, false).expect("video stream").rate,
            FALLBACK_RATE
        );
    }

    #[test]
    fn file_without_video_is_rejected() {
        assert!(parse_probe("", true).is_none());
        assert!(parse_probe("codec_type=audio\n", true).is_none());
    }
}
