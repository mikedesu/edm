//! edm, the evildojo media player: plays video, and music from a playlist with visuals, in
//! the terminal as truecolour Unicode block glyphs.
//!
//! Pictures are plain RGBA buffers until the last step, where notcurses turns them into
//! glyphs. For a video an `ffmpeg` child decodes and scales the frames. For music an effect
//! draws them from what the sound is doing, when a visual is asked for: what the music player
//! shows first is its playlist. Either way a second `ffmpeg` child decodes the sound, this
//! process plays it, and pictures are paced against its position.

mod analysis;
mod audio;
mod browser;
mod canvas;
mod clock;
mod cover;
mod effects;
mod fft;
mod json;
mod layout;
mod library;
mod media;
mod music;
mod net;
mod playlist;
mod tags;
mod term;
mod views;

use std::env;
use std::fmt;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use audio::Audio;
use clock::Clock;
use layout::Layout;
use library::{Named, Saved};
use media::{VideoInfo, VideoPipe};
use music::{Looping, Start};
use term::{Blitter, Caps, Key, Term};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// What the program is called: in what it says of itself, and as the name of the folders it
/// keeps things in. It was `demors` until 2026-11-19.
const NAME: &str = "edm";

const USAGE: &str = "\
Play a video, or music from a playlist with visuals, in the terminal as truecolour
block glyphs.

Usage: edm [OPTIONS] [FILE|FOLDER|PLAYLIST|ADDRESS]...

A video plays alone. Music files go into a playlist, which is what the player shows,
and start to play at once. A folder stands for the music in it and in the folders
in it, and an .m3u8 or .m3u playlist for the files it names. A playlist named alone
is opened under its own name. With nothing named the playlist starts out empty.
A playlist is not kept unless it is saved. Saved ones are .m3u8 files in
~/.local/share/edm/playlists.

The address of a video of YouTube goes into the playlist as well, and its sound
is played: https://www.youtube.com/watch?v=... or https://youtu.be/... The
address of a playlist of YouTube stands for the videos in it, which come in at
the end of the playlist as YouTube lists them. It is yt-dlp that finds the
sound, and that takes some seconds for each video.

What is named and is no sound or video is turned away, with the reason: text,
a picture, a pipe or a device, an address of anything else. If nothing named is
left to play, edm ends there and says why.

Options:
  -b, --blitter <SET>   Glyph set: auto, half, quad, sex or oct [default: auto]
                        Naming a set uses it even where it was not detected
  -e, --effect <NAME>   Show this visual from the start in place of the playlist:
                        bars, vortex, scope, fall, fire, smoke, bars3d, whirlpool,
                        plasma, tunnel, ridges, burst, ring or firewheel
  -a, --auto <SECS>     Show a visual from the start in place of the playlist, and
                        change it by itself every SECS seconds
      --fps <N>         Draw at most N pictures per second
      --start <SECS>    Start this far into the first file
      --volume <0-100>  Sound volume in percent [default: 100]
      --no-audio        Play without sound
      --no-mouse        Leave the mouse to the terminal while music plays
      --no-cover        Show no cover of the album behind the playlist
      --shuffle         Play the files in the order of a shuffle
      --loop <WHAT>     Play again what is over: all, the whole playlist, or one,
                        the file playing
      --stats           Show the frame rate while playing
  -h, --help            Print this help
  -V, --version         Print the version

Keys while a video plays: q quit, space pause, f show the frame rate
Keys while music plays: ? lists them all, and they are these.
";

/// The help: how to start the program, and then what the keys of the music player do, from
/// the same list the player itself shows.
fn usage() -> String {
    let mut usage = String::from(USAGE);
    for (place, keys) in music::KEYS {
        usage += &format!("\n{place}:\n");
        for (key, does) in *keys {
            // The names of keys are padded by hand: an arrow is one column wide and
            // three bytes long.
            let pad = 12usize.saturating_sub(key.chars().count());
            usage += &format!("  {key}{}  {does}\n", " ".repeat(pad));
        }
    }
    usage
}

/// What the program is called, which version of it this is, and which notcurses it runs
/// with: the first things to say when something goes wrong.
fn version() -> String {
    let notcurses = term::notcurses_version();
    format!(
        "{NAME} {} (notcurses {notcurses})",
        env!("CARGO_PKG_VERSION")
    )
}

/// Cell proportions assumed when the terminal does not report pixel sizes.
const DEFAULT_CELL_PX: (u32, u32) = (1, 2);

/// How long the sound has to start playing before video runs on its own clock.
const AUDIO_START_TIMEOUT: Duration = Duration::from_secs(2);

/// Longest single sleep while a frame is not yet due, so keys stay responsive.
const MAX_WAIT: Duration = Duration::from_millis(10);

/// Sleep between checks while paused or while the clock has not started.
const IDLE_POLL: Duration = Duration::from_millis(5);

/// The names of the visuals, for the command line to check against.
fn effect_names() -> Vec<&'static str> {
    effects::all().iter().map(|effect| effect.name()).collect()
}

/// After a resize, decoding restarts this many seconds ahead of the clock, so the first frame
/// at the new size is ready when it comes due.
const RESPAWN_LEAD: f64 = 0.1;

/// Time allowed for buffered sound to play out after the last frame.
const AUDIO_TAIL: Duration = Duration::from_millis(500);

/// Seconds of video between updates of the on-screen frame rate.
const STATS_PERIOD: f64 = 0.5;

#[derive(Debug, PartialEq)]
struct Options {
    /// What is to play, as it was named: files, folders of them, playlists, and addresses
    /// of tracks on the net. With none, the music player opens on an empty playlist.
    paths: Vec<PathBuf>,
    /// `None` picks the glyph set automatically.
    blitter: Option<Blitter>,
    /// The visual to show from the start. `None` shows the playlist, and the first visual
    /// there is once one is asked for.
    effect: Option<String>,
    /// Seconds after which the visual changes by itself, which also shows a visual from the
    /// start. `None` leaves it as it is until a key changes it.
    auto: Option<f64>,
    fps_cap: Option<f64>,
    start: f64,
    volume: u8,
    audio: bool,
    /// Whether the music player takes the mouse. While it does, the terminal selects text
    /// with it only with the shift key held.
    mouse: bool,
    /// Whether the cover of the album lies behind the playlist while a file of it plays.
    cover: bool,
    /// Whether the files play in the order of a shuffle from the start.
    shuffle: bool,
    /// What plays again once it is over, from the start.
    looping: Looping,
    stats: bool,
}

/// What a command line asks for.
#[derive(Debug, PartialEq)]
enum Asked {
    /// To play, in this way.
    Play(Options),
    /// The help.
    Help,
    /// What the program is called, and which version of it this is.
    Version,
}

/// Parse the command line. The help and the version are given as soon as they are asked
/// for: what comes after them on the line is not looked at.
fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Asked> {
    let mut args = args.into_iter();
    let mut options = Options {
        paths: Vec::new(),
        blitter: None,
        effect: None,
        auto: None,
        fps_cap: None,
        start: 0.0,
        volume: 100,
        audio: true,
        mouse: true,
        cover: true,
        shuffle: false,
        looping: Looping::Off,
        stats: false,
    };

    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(Asked::Help),
            "-V" | "--version" => return Ok(Asked::Version),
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
            "-e" | "--effect" => {
                let name = value()?;
                let names = effect_names();
                if !names.contains(&name.as_str()) {
                    let names = names.join(", ");
                    return Err(format!("unknown visual '{name}'; there are {names}").into());
                }
                options.effect = Some(name);
            }
            "-a" | "--auto" => {
                let seconds: f64 = value()?
                    .parse()
                    .map_err(|_| "--auto needs a number of seconds")?;
                if !(seconds.is_finite() && seconds >= 1.0) {
                    return Err("--auto needs a second or more".into());
                }
                options.auto = Some(seconds);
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
            "--no-mouse" => options.mouse = false,
            "--no-cover" => options.cover = false,
            "--shuffle" => options.shuffle = true,
            "--loop" => {
                options.looping = match value()?.as_str() {
                    "all" => Looping::All,
                    "one" => Looping::One,
                    other => {
                        return Err(format!("--loop takes all or one, and not '{other}'").into());
                    }
                }
            }
            "--stats" => options.stats = true,
            option if option.starts_with('-') => {
                return Err(format!("unknown option '{option}'").into());
            }
            _ => options.paths.push(PathBuf::from(&arg)),
        }
    }

    Ok(Asked::Play(options))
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
            "{NAME}: {shown} frames shown, {dropped} dropped ({drawn_fps:.1} of {:.1} fps)",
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

/// Settle on a glyph set for this terminal, tell notcurses to use it, and note anything
/// about the choice that the user should hear of.
fn choose_blitter(term: &mut Term, requested: Option<Blitter>, notes: &mut Vec<String>) -> Blitter {
    let caps = term.caps();
    let in_tmux = env::var_os("TMUX").is_some();
    let carries = |blitter: Blitter| term.libc_knows(blitter.sample());
    let blitter = pick_blitter(requested, &caps, in_tmux.then_some(&carries));
    if let Some(wanted) = requested.filter(|&wanted| wanted != blitter) {
        notes.push(format!(
            "tmux cannot carry {} glyphs: it discards characters its libc does not know. {} glyphs were used",
            wanted.name(),
            blitter.name()
        ));
    }
    if !caps.supports(blitter) {
        term.force_blitter(blitter);
        if requested == Some(blitter) {
            notes.push(format!(
                "{} glyphs are not known to work in this terminal; if the picture looked broken, name a coarser set",
                blitter.name()
            ));
        }
    }
    if !caps.rgb {
        notes.push("the terminal does not report 24-bit colour, so colours are approximate".into());
    }
    blitter
}

/// Play the video in `path`. `notes` are added to and end up in the report.
fn play_video(
    options: &Options,
    path: &Path,
    picture: &VideoInfo,
    has_audio: bool,
    mut notes: Vec<String>,
) -> Result<Report> {
    let rate = options
        .fps_cap
        .map_or(picture.rate, |cap| picture.rate.capped(cap));
    let fps = rate.per_second();

    // The sound device is opened before the terminal is taken over, so that anything the
    // sound libraries print lands on an ordinary screen.
    let mut clock = Clock::new();
    let mut audio = None;
    if options.audio && has_audio {
        match Audio::open(clock.reporter()) {
            Ok(player) => {
                player.set_volume(options.volume);
                audio = Some(player);
            }
            Err(e) => notes.push(format!("no sound: {e}")),
        }
    }

    let mut term = Term::new()?;
    let blitter = choose_blitter(&mut term, options.blitter, &mut notes);

    let fit = |term: &Term| {
        Layout::fit(
            term.size(),
            term.cell_pixels().unwrap_or(DEFAULT_CELL_PX),
            blitter.subpixels(),
            picture.aspect,
        )
    };
    let mut layout = fit(&term);
    // Index of the frame the pipe delivers next. Frame n is current from n / fps seconds.
    let mut index = (options.start * fps).round() as u64;
    let mut video = VideoPipe::spawn(path, index as f64 / fps, layout.width, layout.height, rate)?;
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
                Key::Char('f' | 'F') => {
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
                            path,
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
                _ => {}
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
                && let Err(e) = player.play(path, options.start)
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
                    let reason = failure.map_or_else(
                        || "the sound did not start".into(),
                        |failure| failure.to_string(),
                    );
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

/// The most reasons that are given one by one when nothing that was named is left to play.
const REASONS_GIVEN: usize = 12;

/// What to say when nothing that was named is left to play: each reason on a line of its
/// own, the way a shell would have them, so that a row of them can be read. A long row is
/// cut short, and the rest counted.
fn turned_away(reasons: &[String]) -> String {
    let mut lines: Vec<&str> = reasons.iter().map(String::as_str).collect();
    let more = lines.len().saturating_sub(REASONS_GIVEN);
    lines.truncate(REASONS_GIVEN);
    let counted = format!("and {more} more that cannot be played");
    if more > 0 {
        lines.push(&counted);
    }
    lines.join(&format!("\n{NAME}: "))
}

/// Play what `options` names, and return the report of how it went.
fn play(options: &Options) -> Result<String> {
    if !io::stdout().is_terminal() {
        return Err(format!("standard output is not a terminal, and {NAME} draws on one").into());
    }
    let notes: Vec<String> = tmux_client()
        .and_then(|client| tmux_colour_note(&client))
        .into_iter()
        .collect();

    // With nothing named there is nothing to play yet, and the music player is where
    // something can be found to play.
    if options.paths.is_empty() {
        return Ok(music::run(options, Start::default(), notes)?.to_string());
    }
    // What each thing named is, as far as a look at the disk tells: a folder, a playlist,
    // a file, or something that is turned away.
    let told: Vec<_> = options
        .paths
        .iter()
        .map(|named| library::tell(named))
        .collect();
    // A playlist that is named alone is opened as itself: it keeps its name, and saving
    // it writes the file it came from.
    if let [Ok(Named::List(path))] = told.as_slice() {
        let only = options.paths[0].display();
        let read = library::read_list(path).map_err(|e| format!("{only}: {e}"))?;
        let start = Start {
            tracks: read.files,
            said: library::left_out_note(read.left_out).into_iter().collect(),
            saved: Some(Saved {
                name: tags::stem(path).into_owned(),
                path: path.clone(),
            }),
            known: read.known,
            lists: Vec::new(),
        };
        return Ok(music::run(options, start, notes)?.to_string());
    }
    // A folder or a playlist among the things named makes it music, whatever the files
    // turn out to be. With files alone, the first that can be played decides what kind of
    // playing this is, and a film is played by itself.
    let music = told
        .iter()
        .any(|told| matches!(told, Ok(Named::Folder(_) | Named::List(_) | Named::Net(_))));
    if !music {
        let mut refused = Vec::new();
        let mut first = None;
        for (named, told) in options.paths.iter().zip(&told) {
            let named = named.display();
            let found = match told {
                Ok(Named::File(path)) => media::probe(path).map(|info| (path, info)),
                Ok(_) => continue,
                Err(reason) => Err(reason.clone().into()),
            };
            match found {
                Ok((path, info)) => match info.nothing_to_play() {
                    None => {
                        first = Some((named, path, info));
                        break;
                    }
                    Some(reason) => refused.push(format!("{named}: {reason}")),
                },
                Err(reason) => refused.push(format!("{named}: {reason}")),
            }
        }
        let Some((named, path, info)) = first else {
            return Err(turned_away(&refused).into());
        };
        if let Some(picture) = &info.video {
            if options.paths.len() > 1 {
                return Err(format!("{named} is a video, and a video plays alone").into());
            }
            let report = play_video(options, path, picture, info.has_audio, notes)?;
            return Ok(report.to_string());
        }
    }
    // Music: what is not media is turned away here, and said. With nothing left, there is
    // nothing to open the player on that was asked for.
    let mut gathered = library::expand(&options.paths, &media::no_sound_in);
    // A track on the net wants a program to ask where its sound is. Without that program
    // no such track can play, and it is better said once here than of each in its turn.
    let far = |gathered: &library::Gathered| {
        !gathered.lists.is_empty() || gathered.tracks.iter().any(|track| net::is_address(track))
    };
    if let Some(trouble) = net::tool_trouble()
        && far(&gathered)
    {
        gathered.tracks.retain(|track| !net::is_address(track));
        gathered.lists.clear();
        gathered.said.insert(0, trouble);
    }
    // A playlist on the net has nothing in it yet: it is read once the player is up.
    if gathered.tracks.is_empty() && gathered.lists.is_empty() {
        return Err(turned_away(&gathered.said).into());
    }
    let start = Start {
        tracks: gathered.tracks,
        said: gathered.said,
        saved: None,
        known: gathered.known,
        lists: gathered.lists,
    };
    Ok(music::run(options, start, notes)?.to_string())
}

fn main() -> ExitCode {
    // First of all, while this is the only thread there is: it changes the environment.
    net::look_names_up_briskly();
    term::leave_resizes_to_notcurses();
    let options = match parse_args(env::args().skip(1)) {
        Ok(Asked::Play(options)) => options,
        Ok(Asked::Help) => {
            print!("{}", usage());
            return ExitCode::SUCCESS;
        }
        Ok(Asked::Version) => {
            println!("{}", version());
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{NAME}: {e}\n\n{}", usage());
            return ExitCode::from(2);
        }
    };
    match play(&options) {
        Ok(report) => {
            eprint!("{report}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{NAME}: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(args: &[&str]) -> Result<Asked> {
        parse_args(args.iter().map(|arg| arg.to_string()))
    }

    /// The options a command line gives, or `None` where it asks for the help or the
    /// version instead of for something to be played.
    fn parse(args: &[&str]) -> Result<Option<Options>> {
        Ok(match asked(args)? {
            Asked::Play(options) => Some(options),
            Asked::Help | Asked::Version => None,
        })
    }

    #[test]
    fn a_bare_path_plays_with_defaults() {
        let options = parse(&["intro.mkv"]).unwrap().expect("not help");
        let defaults = Options {
            paths: vec![PathBuf::from("intro.mkv")],
            blitter: None,
            effect: None,
            auto: None,
            fps_cap: None,
            start: 0.0,
            volume: 100,
            audio: true,
            mouse: true,
            cover: true,
            shuffle: false,
            looping: Looping::Off,
            stats: false,
        };
        assert_eq!(options, defaults);
    }

    #[test]
    fn loop_takes_all_or_one() {
        let options = parse(&["--loop", "all", "a.mp3"])
            .unwrap()
            .expect("not help");
        assert_eq!(options.looping, Looping::All);
        let error = parse(&["--loop", "twice", "a.mp3"])
            .unwrap_err()
            .to_string();
        assert_eq!(error, "--loop takes all or one, and not 'twice'");
        let error = parse(&["a.mp3", "--loop"]).unwrap_err().to_string();
        assert_eq!(error, "--loop needs a value");
        assert!(USAGE.contains("\n      --shuffle "));
        assert!(USAGE.contains("\n      --loop <WHAT> "));
        assert!(
            usage().contains("\n  s             shuffle, and the playlist's own order again\n")
        );
    }

    #[test]
    fn every_option_is_read() {
        let args = [
            "-b",
            "oct",
            "-e",
            "scope",
            "--fps",
            "30",
            "--start",
            "12.5",
            "--volume",
            "0",
            "--no-audio",
            "--no-mouse",
            "--no-cover",
            "--shuffle",
            "--loop",
            "one",
            "--stats",
            "a.mp4",
        ];
        let options = parse(&args).unwrap().expect("not help");
        assert_eq!(options.blitter, Some(Blitter::Octant));
        assert_eq!(options.effect.as_deref(), Some("scope"));
        assert_eq!(options.fps_cap, Some(30.0));
        assert_eq!(options.start, 12.5);
        assert_eq!(options.volume, 0);
        assert!(!options.audio);
        assert!(!options.mouse);
        assert!(!options.cover);
        assert!(options.shuffle);
        assert_eq!(options.looping, Looping::One);
        assert!(options.stats);
        assert_eq!(options.paths, [PathBuf::from("a.mp4")]);
    }

    #[test]
    fn no_file_at_all_is_not_a_mistake() {
        let options = parse(&[]).unwrap().expect("not help");
        assert!(options.paths.is_empty());
        let options = parse(&["--stats"]).unwrap().expect("not help");
        assert!(options.paths.is_empty());
        assert!(options.stats);
    }

    #[test]
    fn several_files_are_kept_in_the_order_given() {
        let options = parse(&["b.flac", "--stats", "a.mp3", "c.ogg"])
            .unwrap()
            .expect("not help");
        let names: Vec<_> = options.paths.iter().map(|path| path.to_str()).collect();
        assert_eq!(names, [Some("b.flac"), Some("a.mp3"), Some("c.ogg")]);
    }

    #[test]
    fn the_visual_can_be_set_to_change_by_itself() {
        let options = parse(&["--auto", "30", "a.mp3"])
            .unwrap()
            .expect("not help");
        assert_eq!(options.auto, Some(30.0));
        let options = parse(&["-a", "7.5", "a.mp3"]).unwrap().expect("not help");
        assert_eq!(options.auto, Some(7.5));
        for (bad, message) in [
            ("soon", "--auto needs a number of seconds"),
            ("0.5", "--auto needs a second or more"),
            ("-3", "--auto needs a second or more"),
            ("inf", "--auto needs a second or more"),
        ] {
            let error = parse(&["--auto", bad, "a.mp3"]).unwrap_err().to_string();
            assert_eq!(error, message, "for {bad}");
        }
        assert!(USAGE.contains("--auto"));
    }

    #[test]
    fn every_visual_can_be_named_and_no_other() {
        for name in effect_names() {
            let options = parse(&["--effect", name, "a.mp3"])
                .unwrap()
                .expect("not help");
            assert_eq!(options.effect.as_deref(), Some(name));
        }
        let listed = USAGE
            .split_once("in place of the playlist:")
            .and_then(|(_, after)| after.split_once("--auto"))
            .expect("the help lists the visuals")
            .0;
        for name in effect_names() {
            let found = listed
                .split(|letter: char| !letter.is_alphanumeric())
                .any(|word| word == name);
            assert!(found, "the help does not list {name}");
        }
        let unknown = parse(&["-e", "lasers", "a.mp3"]).unwrap_err().to_string();
        assert!(
            unknown.starts_with("unknown visual 'lasers'; there are bars, vortex, scope, fall"),
            "{unknown}"
        );
    }

    #[test]
    fn the_help_calls_the_program_by_its_name() {
        // The text of the help is written out, and the name is in it twice.
        assert!(USAGE.contains(&format!("\nUsage: {NAME} [OPTIONS]")));
        assert!(USAGE.contains(&format!("~/.local/share/{NAME}/playlists")));
    }

    #[test]
    fn the_help_lists_the_keys_of_the_music_player() {
        let usage = usage();
        assert!(usage.starts_with("Play a video"));
        for (place, keys) in music::KEYS {
            assert!(usage.contains(&format!("\n{place}:\n")), "{place}");
            for (key, does) in *keys {
                assert!(usage.contains(does), "{key} is not explained");
            }
        }
        assert!(usage.contains("\n  space         start and stop the sound\n"));
        assert!(
            usage.contains("\n  ← →           "),
            "an arrow is one column wide"
        );
        // Nothing runs past the edge of a terminal of the usual width.
        for line in usage.lines() {
            assert!(line.chars().count() <= 84, "too long: {line}");
        }
    }

    #[test]
    fn what_was_turned_away_is_said_a_line_each_and_a_long_row_cut_short() {
        let reasons = |count: usize| -> Vec<String> {
            (0..count).map(|n| format!("{n}.txt: it is text")).collect()
        };
        assert_eq!(turned_away(&reasons(1)), "0.txt: it is text");
        assert_eq!(
            turned_away(&reasons(2)),
            "0.txt: it is text\nedm: 1.txt: it is text"
        );
        let all = turned_away(&reasons(REASONS_GIVEN));
        assert_eq!(all.lines().count(), REASONS_GIVEN);
        assert!(!all.contains("more"));
        let many = turned_away(&reasons(REASONS_GIVEN + 30));
        assert_eq!(many.lines().count(), REASONS_GIVEN + 1);
        assert!(
            many.ends_with("\nedm: and 30 more that cannot be played"),
            "{many}"
        );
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
        assert_eq!(asked(&["a.mp4", "--help"]).unwrap(), Asked::Help);
        assert_eq!(asked(&["-h"]).unwrap(), Asked::Help);
    }

    #[test]
    fn the_version_is_asked_for_like_the_help() {
        assert_eq!(asked(&["--version"]).unwrap(), Asked::Version);
        assert_eq!(asked(&["a.mp4", "-V"]).unwrap(), Asked::Version);
        // Whichever of the two comes first is the one that is given.
        assert_eq!(asked(&["--version", "--help"]).unwrap(), Asked::Version);
        assert_eq!(asked(&["--help", "--version"]).unwrap(), Asked::Help);
        // What comes before it still has to make sense.
        assert!(asked(&["--loud", "--version"]).is_err());
        assert!(USAGE.contains("\n  -V, --version "));
    }

    #[test]
    fn the_version_names_the_program_its_number_and_notcurses() {
        let version = version();
        let number = env!("CARGO_PKG_VERSION");
        assert!(
            version.starts_with(&format!("{NAME} {number} (notcurses ")),
            "{version}"
        );
        // notcurses says it as three numbers with dots between, and nothing of ours is
        // put in its place where it says nothing.
        let theirs = version.rsplit("notcurses ").next().expect("the last part");
        let theirs = theirs.trim_end_matches(')');
        assert_eq!(theirs.split('.').count(), 3, "{version}");
        assert!(
            theirs.split('.').all(|part| part.parse::<u32>().is_ok()),
            "{version}"
        );
    }

    #[test]
    fn bad_command_lines_are_rejected_with_a_reason() {
        let reason = |args: &[&str]| parse(args).unwrap_err().to_string();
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
edm: 90 frames shown, 30 dropped (45.0 of 60.0 fps)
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
