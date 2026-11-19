//! demors: plays a video in the terminal as truecolour Unicode block glyphs.
//!
//! An `ffmpeg` child decodes and scales frames into plain RGBA buffers. notcurses turns each
//! buffer into glyphs as the last step. A second `ffmpeg` child decodes the sound, which is
//! played from this process. Frames are paced against the position of the sound.

mod audio;
mod clock;
mod layout;
mod media;
mod term;

use std::env;
use std::fmt;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use audio::Audio;
use clock::Clock;
use layout::Layout;
use media::VideoPipe;
use term::{Blitter, Caps, Key, Term};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "\
Play a video in the terminal as truecolour block glyphs.

Usage: demors [OPTIONS] <VIDEO>

Options:
  -b, --blitter <SET>   Glyph set: auto, half, quad, sex or oct [default: auto]
                        Naming a set uses it even where it was not detected
      --fps <N>         Draw at most N frames per second
      --start <SECS>    Start this far into the video
      --volume <0-100>  Sound volume in percent [default: 100]
      --no-audio        Play without sound
      --stats           Show frame rate and drops while playing
  -h, --help            Print this help

Keys: q quit, space pause, s stats
";

/// Cell proportions assumed when the terminal does not report pixel sizes.
const DEFAULT_CELL_PX: (u32, u32) = (1, 2);

/// How long the sound has to start playing before video runs on its own clock.
const AUDIO_START_TIMEOUT: Duration = Duration::from_secs(2);

/// Longest single sleep while a frame is not yet due, so keys stay responsive.
const MAX_WAIT: Duration = Duration::from_millis(10);

/// Sleep between checks while paused or while the clock has not started.
const IDLE_POLL: Duration = Duration::from_millis(5);

/// After a resize, decoding restarts this many seconds ahead of the clock, so the first frame
/// at the new size is ready when it comes due.
const RESPAWN_LEAD: f64 = 0.1;

/// Time allowed for buffered sound to play out after the last frame.
const AUDIO_TAIL: Duration = Duration::from_millis(500);

/// Seconds of video between updates of the on-screen frame rate.
const STATS_PERIOD: f64 = 0.5;

#[derive(Debug, PartialEq)]
struct Options {
    path: PathBuf,
    /// `None` picks the glyph set automatically.
    blitter: Option<Blitter>,
    fps_cap: Option<f64>,
    start: f64,
    volume: u8,
    audio: bool,
    stats: bool,
}

/// Parse the command line. `Ok(None)` means help was requested.
fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Options>> {
    let mut args = args.into_iter();
    let mut path = None;
    let mut options = Options {
        path: PathBuf::new(),
        blitter: None,
        fps_cap: None,
        start: 0.0,
        volume: 100,
        audio: true,
        stats: false,
    };

    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "-b" | "--blitter" => {
                options.blitter = match value()?.as_str() {
                    "auto" => None,
                    "half" => Some(Blitter::Half),
                    "quad" => Some(Blitter::Quadrant),
                    "sex" => Some(Blitter::Sextant),
                    "oct" => Some(Blitter::Octant),
                    other => return Err(format!("unknown glyph set '{other}'").into()),
                }
            }
            "--fps" => {
                let fps: f64 = value()?.parse().map_err(|_| "--fps needs a number")?;
                if !(fps.is_finite() && fps > 0.0) {
                    return Err("--fps must be above zero".into());
                }
                options.fps_cap = Some(fps);
            }
            "--start" => {
                let start: f64 = value()?
                    .parse()
                    .map_err(|_| "--start needs a number of seconds")?;
                if !(start.is_finite() && start >= 0.0) {
                    return Err("--start cannot be negative".into());
                }
                options.start = start;
            }
            "--volume" => {
                let volume: u8 = value()?
                    .parse()
                    .map_err(|_| "--volume needs a number from 0 to 100")?;
                if volume > 100 {
                    return Err("--volume needs a number from 0 to 100".into());
                }
                options.volume = volume;
            }
            "--no-audio" => options.audio = false,
            "--stats" => options.stats = true,
            option if option.starts_with('-') => {
                return Err(format!("unknown option '{option}'").into());
            }
            _ if path.is_some() => return Err("only one video can be played".into()),
            _ => path = Some(PathBuf::from(&arg)),
        }
    }

    options.path = path.ok_or("no video given")?;
    Ok(Some(options))
}

/// Glyph set to draw with: the one asked for, else the densest that should work.
///
/// `tmux_carries` is `None` outside tmux. Inside, it tells whether tmux will pass a glyph set
/// on: tmux discards characters its libc does not know, and the picture would come out blank.
/// A set tmux cannot carry gives way to the densest one it can.
///
/// tmux also hides the real terminal, so notcurses allows half blocks only. Most current
/// terminals draw sextants, so those are the floor inside tmux.
fn pick_blitter(
    requested: Option<Blitter>,
    caps: &Caps,
    tmux_carries: Option<&dyn Fn(Blitter) -> bool>,
) -> Blitter {
    let Some(carries) = tmux_carries else {
        return requested.unwrap_or(caps.best());
    };
    let wanted = requested.unwrap_or(caps.best().max(Blitter::Sextant));
    [Blitter::Octant, Blitter::Sextant, Blitter::Quadrant]
        .into_iter()
        .find(|&blitter| blitter <= wanted && carries(blitter))
        .unwrap_or(Blitter::Half)
}

/// Explain washed-out colour inside tmux, given tmux's `client_termname client_termfeatures`.
///
/// tmux forwards 24-bit colour only to a client it believes accepts it. Otherwise it maps every
/// colour to the 256-colour palette, where dark and muted tones land on the grey ramp.
fn tmux_colour_note(client: &str) -> Option<String> {
    let mut words = client.split_whitespace();
    let term_name = words.next()?; // empty when no client is attached
    let features = words.next().unwrap_or_default();
    if features.split(',').any(|feature| feature == "RGB") {
        return None;
    }
    Some(format!(
        "tmux is reducing colour to 256 because its client lacks the RGB feature.\n      \
         Add this line to ~/.tmux.conf, then detach and attach:\n      \
         set -as terminal-features ',{term_name}:RGB'"
    ))
}

/// Ask tmux, if this is running inside it, how its client is set up.
fn tmux_client() -> Option<String> {
    env::var_os("TMUX")?;
    let output = Command::new("tmux")
        .args([
            "display-message",
            "-p",
            "#{client_termname} #{client_termfeatures}",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[derive(Default)]
struct Stats {
    shown: u64,
    dropped: u64,
    draw_total: Duration,
    draw_worst: Duration,
}

/// Live frame-rate line for the top-left corner.
///
/// The rate is the share of due frames that were drawn, times the video's rate. Counting
/// frames rather than wall time keeps pauses and start-up out of the figure.
struct Meter {
    visible: bool,
    line: String,
    fps: f64,
    shown_then: u64,
    dropped_then: u64,
}

impl Meter {
    fn new(visible: bool, fps: f64) -> Self {
        Self {
            visible,
            line: String::new(),
            fps,
            shown_then: 0,
            dropped_then: 0,
        }
    }

    fn line(&self) -> Option<&str> {
        self.visible.then_some(self.line.as_str())
    }

    /// Recompute the line if it is due. Call after every frame, shown or dropped.
    fn update(&mut self, stats: &Stats) {
        let shown = stats.shown - self.shown_then;
        let due = shown + stats.dropped - self.dropped_then;
        if (due as f64) < self.fps * STATS_PERIOD {
            return;
        }
        let rate = self.fps * shown as f64 / due as f64;
        self.line = format!(" {rate:5.1} fps  {} dropped ", stats.dropped);
        self.shown_then = stats.shown;
        self.dropped_then = stats.dropped;
    }
}

/// What happened, printed once the terminal is restored.
struct Report {
    stats: Stats,
    fps: f64,
    blitter: Blitter,
    layout: Layout,
    terminal: (u32, u32),
    clock: &'static str,
    /// The sound device and how it behaved, if sound was played.
    sound: Option<String>,
    notes: Vec<String>,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Stats {
            shown,
            dropped,
            draw_total,
            draw_worst,
        } = self.stats;
        let frames = shown + dropped;
        let drawn_fps = if frames > 0 {
            self.fps * shown as f64 / frames as f64
        } else {
            0.0
        };
        let draw_average = if shown > 0 {
            draw_total.as_secs_f64() * 1e3 / shown as f64
        } else {
            0.0
        };
        let (sub_x, sub_y) = self.blitter.subpixels();
        writeln!(
            f,
            "demors: {shown} frames shown, {dropped} dropped ({drawn_fps:.1} of {:.1} fps)",
            self.fps
        )?;
        writeln!(
            f,
            "  {} glyphs: {}x{} sub-pixels in {}x{} of {}x{} cells",
            self.blitter.name(),
            self.layout.width,
            self.layout.height,
            self.layout.width / sub_x,
            self.layout.height / sub_y,
            self.terminal.0,
            self.terminal.1,
        )?;
        writeln!(
            f,
            "  draw {draw_average:.1} ms average, {:.1} ms worst; clock: {}",
            draw_worst.as_secs_f64() * 1e3,
            self.clock
        )?;
        if let Some(sound) = &self.sound {
            writeln!(f, "  sound: {sound}")?;
        }
        self.notes
            .iter()
            .try_for_each(|note| writeln!(f, "note: {note}"))
    }
}

fn draw(
    term: &mut Term,
    frame: &[u8],
    layout: &Layout,
    blitter: Blitter,
    overlay: Option<&str>,
) -> Result<()> {
    term.blit(
        frame,
        layout.width,
        layout.height,
        layout.x,
        layout.y,
        blitter,
    )?;
    if let Some(text) = overlay {
        term.put_text(0, 0, text);
    }
    term.render()
}

fn run(options: &Options) -> Result<Report> {
    if !io::stdout().is_terminal() {
        return Err("standard output is not a terminal, and demors draws on one".into());
    }
    let info = media::probe(&options.path)?;
    let rate = options
        .fps_cap
        .map_or(info.rate, |cap| info.rate.capped(cap));
    let fps = rate.per_second();
    let mut notes: Vec<String> = tmux_client()
        .and_then(|client| tmux_colour_note(&client))
        .into_iter()
        .collect();

    // The sound device is opened before the terminal is taken over, so that anything the
    // sound libraries print lands on an ordinary screen.
    let mut clock = Clock::new();
    let mut audio = None;
    if options.audio && info.has_audio {
        match Audio::open(clock.reporter()) {
            Ok(player) => {
                player.set_volume(options.volume);
                audio = Some(player);
            }
            Err(e) => notes.push(format!("no sound: {e}")),
        }
    }

    let mut term = Term::new()?;
    let caps = term.caps();
    let in_tmux = env::var_os("TMUX").is_some();
    let carries = |blitter: Blitter| term.libc_knows(blitter.sample());
    let blitter = pick_blitter(options.blitter, &caps, in_tmux.then_some(&carries));
    if let Some(wanted) = options.blitter.filter(|&wanted| wanted != blitter) {
        notes.push(format!(
            "tmux cannot carry {} glyphs: it discards characters its libc does not know. {} glyphs were used",
            wanted.name(),
            blitter.name()
        ));
    }
    if !caps.supports(blitter) {
        term.force_blitter(blitter);
        if options.blitter == Some(blitter) {
            notes.push(format!(
                "{} glyphs are not known to work in this terminal; if the picture looked broken, name a coarser set",
                blitter.name()
            ));
        }
    }
    if !caps.rgb {
        notes.push("the terminal does not report 24-bit colour, so colours are approximate".into());
    }

    let fit = |term: &Term| {
        Layout::fit(
            term.size(),
            term.cell_pixels().unwrap_or(DEFAULT_CELL_PX),
            blitter.subpixels(),
            info.aspect,
        )
    };
    let mut layout = fit(&term);
    // Index of the frame the pipe delivers next. Frame n is current from n / fps seconds.
    let mut index = (options.start * fps).round() as u64;
    let mut video = VideoPipe::spawn(
        &options.path,
        index as f64 / fps,
        layout.width,
        layout.height,
        rate,
    )?;
    let mut frame = vec![0u8; layout.frame_bytes()];

    let mut clock_source = if audio.is_some() { "audio" } else { "wall" };
    let mut sound_started = false;
    let mut audio_deadline = Instant::now() + AUDIO_START_TIMEOUT;

    let mut stats = Stats::default();
    let mut meter = Meter::new(options.stats, fps);
    let mut paused = false;
    let mut have_frame = false; // `frame` holds frame `index`, neither shown nor dropped yet
    let mut picture_up = false; // a picture is on screen at the current layout
    let mut reached_end = false;

    'play: loop {
        while let Some(key) = term.poll() {
            match key {
                Key::Char('q' | 'Q') | Key::Eof => break 'play,
                Key::Char(' ') => {
                    paused = !paused;
                    if let Some(player) = audio.as_ref() {
                        player.set_paused(paused);
                    }
                    if paused {
                        clock.pause()
                    } else {
                        clock.resume()
                    }
                }
                Key::Char('s' | 'S') => {
                    meter.visible = !meter.visible;
                    term.erase(); // the line may sit outside the picture, where no frame overwrites it
                    picture_up = false;
                }
                Key::Resize => {
                    term.refresh()?;
                    let resized = fit(&term);
                    if resized != layout {
                        layout = resized;
                        term.erase();
                        let resume_at = clock.now().unwrap_or(index as f64 / fps) + RESPAWN_LEAD;
                        index = (resume_at * fps).ceil() as u64;
                        video = VideoPipe::spawn(
                            &options.path,
                            index as f64 / fps,
                            layout.width,
                            layout.height,
                            rate,
                        )?;
                        frame.resize(layout.frame_bytes(), 0);
                        have_frame = false;
                        picture_up = false;
                    }
                }
                Key::Char(_) | Key::Other => {}
            }
        }

        if !have_frame && (!paused || !picture_up) {
            if !video.read_frame(&mut frame)? {
                reached_end = true;
                break;
            }
            have_frame = true;
        }
        if have_frame && !picture_up {
            // Show a picture at once instead of a blank screen: at start-up while the sound
            // gets going, and after a resize or an erase while paused.
            draw(&mut term, &frame, &layout, blitter, meter.line())?;
            picture_up = true;
        }
        if !sound_started {
            // The sound starts once the first picture is up. Its decoder is the quicker of the
            // two to get going, and sound that ran ahead would cost the first frames.
            sound_started = true;
            audio_deadline = Instant::now() + AUDIO_START_TIMEOUT;
            if let Some(player) = audio.as_mut()
                && let Err(e) = player.play(&options.path, options.start)
            {
                notes.push(format!("no sound: {e}"));
                audio = None;
                clock_source = "wall";
            }
        }
        if paused {
            thread::sleep(IDLE_POLL);
            continue;
        }

        let due = index as f64 / fps;
        let Some(now) = clock.now() else {
            // With sound, the clock starts when the first samples reach the device.
            let failure = audio.as_ref().and_then(Audio::failure);
            if audio.is_some() && failure.is_none() && Instant::now() < audio_deadline {
                thread::sleep(IDLE_POLL);
            } else {
                if audio.is_some() {
                    let reason = failure.unwrap_or_else(|| "the sound did not start".into());
                    notes.push(format!("no sound: {reason}; video ran on its own clock"));
                    clock_source = "wall";
                }
                clock.start_at(due);
            }
            continue;
        };
        if now < due {
            thread::sleep(Duration::from_secs_f64(due - now).min(MAX_WAIT));
            continue;
        }

        if now < due + 1.0 / fps {
            let began = Instant::now();
            draw(&mut term, &frame, &layout, blitter, meter.line())?;
            let took = began.elapsed();
            stats.shown += 1;
            stats.draw_total += took;
            stats.draw_worst = stats.draw_worst.max(took);
        } else {
            // A newer frame is already due. Skipping this one keeps the picture in step.
            stats.dropped += 1;
        }
        meter.update(&stats);
        have_frame = false;
        index += 1;
    }

    let sound = audio.as_ref().map(Audio::summary);
    if clock_source == "audio"
        && let Some(reason) = audio.as_ref().and_then(Audio::failure)
    {
        notes.push(format!("the sound stopped: {reason}"));
    }
    if reached_end && let Some(player) = audio.take() {
        player.finish(AUDIO_TAIL);
    }
    drop(audio);
    drop(video);
    let terminal = term.size();
    drop(term); // restore the terminal before anything is printed

    Ok(Report {
        stats,
        fps,
        blitter,
        layout,
        terminal,
        clock: clock_source,
        sound,
        notes,
    })
}

fn main() -> ExitCode {
    let options = match parse_args(env::args().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("demors: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&options) {
        Ok(report) => {
            eprint!("{report}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("demors: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Options>> {
        parse_args(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn a_bare_path_plays_with_defaults() {
        let options = parse(&["intro.mkv"]).unwrap().expect("not help");
        let defaults = Options {
            path: PathBuf::from("intro.mkv"),
            blitter: None,
            fps_cap: None,
            start: 0.0,
            volume: 100,
            audio: true,
            stats: false,
        };
        assert_eq!(options, defaults);
    }

    #[test]
    fn every_option_is_read() {
        let args = [
            "-b",
            "oct",
            "--fps",
            "30",
            "--start",
            "12.5",
            "--volume",
            "0",
            "--no-audio",
            "--stats",
            "a.mp4",
        ];
        let options = parse(&args).unwrap().expect("not help");
        assert_eq!(options.blitter, Some(Blitter::Octant));
        assert_eq!(options.fps_cap, Some(30.0));
        assert_eq!(options.start, 12.5);
        assert_eq!(options.volume, 0);
        assert!(!options.audio);
        assert!(options.stats);
        assert_eq!(options.path, PathBuf::from("a.mp4"));
    }

    #[test]
    fn auto_blitter_clears_an_earlier_choice() {
        let options = parse(&["-b", "half", "--blitter", "auto", "a.mp4"])
            .unwrap()
            .expect("not help");
        assert_eq!(options.blitter, None);
    }

    #[test]
    fn help_wins_over_everything_else() {
        assert_eq!(parse(&["a.mp4", "--help"]).unwrap(), None);
    }

    #[test]
    fn bad_command_lines_are_rejected_with_a_reason() {
        let reason = |args: &[&str]| parse(args).unwrap_err().to_string();
        assert_eq!(reason(&[]), "no video given");
        assert_eq!(reason(&["a.mp4", "b.mp4"]), "only one video can be played");
        assert_eq!(
            reason(&["--blitter", "braille", "a.mp4"]),
            "unknown glyph set 'braille'"
        );
        assert_eq!(reason(&["a.mp4", "--fps"]), "--fps needs a value");
        assert_eq!(reason(&["--fps", "0", "a.mp4"]), "--fps must be above zero");
        assert_eq!(
            reason(&["--start", "-3", "a.mp4"]),
            "--start cannot be negative"
        );
        assert_eq!(
            reason(&["--volume", "101", "a.mp4"]),
            "--volume needs a number from 0 to 100"
        );
        assert_eq!(reason(&["--loud", "a.mp4"]), "unknown option '--loud'");
    }

    const HALF_ONLY: Caps = Caps {
        rgb: true,
        quadrants: false,
        sextants: false,
        octants: false,
    };
    const SEXTANTS: Caps = Caps {
        rgb: true,
        quadrants: true,
        sextants: true,
        octants: false,
    };
    const OCTANTS: Caps = Caps {
        rgb: true,
        quadrants: true,
        sextants: true,
        octants: true,
    };

    /// A tmux whose libc knows everything.
    fn carries_all(_: Blitter) -> bool {
        true
    }

    /// A tmux whose libc predates Unicode 16, as on Debian 12.
    fn carries_up_to_sextants(blitter: Blitter) -> bool {
        blitter <= Blitter::Sextant
    }

    #[test]
    fn a_named_blitter_is_used_whatever_was_detected() {
        assert_eq!(
            pick_blitter(Some(Blitter::Octant), &HALF_ONLY, None),
            Blitter::Octant
        );
        assert_eq!(
            pick_blitter(Some(Blitter::Half), &OCTANTS, Some(&carries_all)),
            Blitter::Half
        );
        assert_eq!(
            pick_blitter(Some(Blitter::Octant), &HALF_ONLY, Some(&carries_all)),
            Blitter::Octant
        );
    }

    #[test]
    fn auto_follows_detection_outside_tmux() {
        assert_eq!(pick_blitter(None, &HALF_ONLY, None), Blitter::Half);
        assert_eq!(pick_blitter(None, &SEXTANTS, None), Blitter::Sextant);
        assert_eq!(pick_blitter(None, &OCTANTS, None), Blitter::Octant);
    }

    #[test]
    fn auto_assumes_at_least_sextants_inside_tmux() {
        assert_eq!(
            pick_blitter(None, &HALF_ONLY, Some(&carries_all)),
            Blitter::Sextant
        );
        assert_eq!(
            pick_blitter(None, &OCTANTS, Some(&carries_all)),
            Blitter::Octant
        );
    }

    #[test]
    fn a_blitter_tmux_would_discard_gives_way_to_the_densest_it_carries() {
        assert_eq!(
            pick_blitter(
                Some(Blitter::Octant),
                &OCTANTS,
                Some(&carries_up_to_sextants)
            ),
            Blitter::Sextant
        );
        assert_eq!(
            pick_blitter(
                Some(Blitter::Quadrant),
                &OCTANTS,
                Some(&carries_up_to_sextants)
            ),
            Blitter::Quadrant
        );
        assert_eq!(
            pick_blitter(None, &HALF_ONLY, Some(&|_| false)),
            Blitter::Half
        );
    }

    #[test]
    fn tmux_client_without_rgb_gets_a_fix_naming_its_terminal() {
        let note = tmux_colour_note("xterm-256color bpaste,ccolour,clipboard,cstyle,focus,title\n")
            .expect("a note");
        assert!(
            note.contains("set -as terminal-features ',xterm-256color:RGB'"),
            "{note}"
        );
    }

    #[test]
    fn tmux_client_with_rgb_needs_no_note() {
        assert_eq!(
            tmux_colour_note("xterm-256color 256,RGB,bpaste,title\n"),
            None
        );
    }

    #[test]
    fn tmux_without_an_attached_client_needs_no_note() {
        assert_eq!(tmux_colour_note(" \n"), None);
        assert_eq!(tmux_colour_note(""), None);
    }

    #[test]
    fn tmux_client_with_no_features_at_all_gets_the_note() {
        assert!(tmux_colour_note("screen\n").is_some());
    }

    #[test]
    fn meter_reports_the_share_of_due_frames_drawn() {
        let mut meter = Meter::new(true, 60.0);
        let mut stats = Stats::default();
        assert_eq!(meter.line(), Some(""));

        // Not enough frames yet for a reading.
        stats.shown = 20;
        meter.update(&stats);
        assert_eq!(meter.line(), Some(""));

        // Half a second of video: 30 frames due, 24 drawn.
        stats.shown = 24;
        stats.dropped = 6;
        meter.update(&stats);
        assert_eq!(meter.line(), Some("  48.0 fps  6 dropped "));

        // The next window counts only its own frames, but drops stay cumulative.
        stats.shown += 30;
        meter.update(&stats);
        assert_eq!(meter.line(), Some("  60.0 fps  6 dropped "));
    }

    #[test]
    fn hidden_meter_draws_nothing() {
        assert_eq!(Meter::new(false, 60.0).line(), None);
    }

    #[test]
    fn report_states_the_rate_actually_drawn() {
        let report = Report {
            stats: Stats {
                shown: 90,
                dropped: 30,
                draw_total: Duration::from_millis(450),
                draw_worst: Duration::from_millis(12),
            },
            fps: 60.0,
            blitter: Blitter::Sextant,
            layout: Layout {
                width: 356,
                height: 150,
                x: 6,
                y: 0,
            },
            terminal: (190, 50),
            clock: "audio",
            sound: Some("alsa:default, 48000 Hz, 30 ms latency".into()),
            notes: vec!["something worth knowing".into()],
        };
        let expected = "\
demors: 90 frames shown, 30 dropped (45.0 of 60.0 fps)
  sextant glyphs: 356x150 sub-pixels in 178x50 of 190x50 cells
  draw 5.0 ms average, 12.0 ms worst; clock: audio
  sound: alsa:default, 48000 Hz, 30 ms latency
note: something worth knowing
";
        assert_eq!(report.to_string(), expected);

        let silent = Report {
            sound: None,
            notes: Vec::new(),
            ..report
        };
        assert_eq!(silent.to_string().lines().count(), 3);
    }
}
