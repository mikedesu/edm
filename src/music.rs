//! Music, with a visual that moves to it filling the terminal.

use std::fmt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::analysis::Analyzer;
use crate::audio::{Audio, Failure};
use crate::canvas::Canvas;
use crate::clock::Clock;
use crate::effects::{self, Scene};
use crate::media;
use crate::term::{Blitter, Key, PanelId, Rgb8, Term};
use crate::{DEFAULT_CELL_PX, IDLE_POLL, Options, Result};

/// Pictures drawn each second, unless `--fps` asks for fewer.
const DEFAULT_FPS: f64 = 60.0;

/// How far an arrow key moves through the file, in seconds, and how far it moves the volume,
/// in percent.
const SEEK_STEP: f64 = 5.0;
const VOLUME_STEP: u8 = 5;

/// Going back from further into a file than this many seconds restarts the file. From nearer
/// its start, it goes to the file before.
const RESTART_AFTER: f64 = 3.0;

/// How long the bar at the bottom stays up after a key or a new file.
const BAR_LINGER: Duration = Duration::from_secs(4);

/// How far past the sound being heard the analysis looks, in seconds. A spectrum is taken
/// from a stretch of sound and tells most about the middle of it, and a picture takes a
/// moment to reach the screen. Looking ahead makes up for both, and it can be done because
/// the device is handed sound a little before it plays it.
const LOOKAHEAD: f64 = 0.03;

/// The longest step in time an effect is asked to take, in seconds, whatever held things up.
const MAX_STEP: f32 = 0.1;

/// How often the frame rate on screen is worked out anew.
const PACE_PERIOD: Duration = Duration::from_millis(500);

/// How long a visual is shown before the next when they change by themselves and no time
/// was asked for, in seconds. And how long a change that has come due is held back for a
/// beat to land on.
const AUTO_EVERY: f32 = 20.0;
const AUTO_WAIT: f32 = 2.0;

const TITLE: Rgb8 = [240, 240, 245];
const DETAIL: Rgb8 = [165, 165, 190];
const PLAYED: Rgb8 = [255, 70, 150];
const TO_PLAY: Rgb8 = [95, 95, 120];

/// The file that is playing, and what plays it.
struct Deck<'a> {
    files: &'a [PathBuf],
    index: usize,
    title: String,
    duration: Option<f64>,
    audio: Audio,
    clock: Clock,
    analyzer: Analyzer,
    paused: bool,
    volume: u8,
    /// Which of the files have begun to play at some point.
    heard: Vec<bool>,
    notes: Vec<String>,
}

impl Deck<'_> {
    /// Start file `index` at `at` seconds. If that fails the reason is noted, and what was
    /// playing goes on.
    fn start(&mut self, index: usize, at: f64) -> bool {
        let path = &self.files[index];
        let begun = media::probe(path).and_then(|info| {
            if !info.has_audio {
                return Err("there is no sound in it".into());
            }
            self.audio.play(path, at)?;
            Ok(info)
        });
        match begun {
            Ok(info) => {
                self.index = index;
                self.title = info.title.unwrap_or_else(|| stem(path));
                self.duration = info.duration;
                self.clock.seek(at);
                self.analyzer.reset();
                self.heard[index] = true;
                true
            }
            Err(e) => {
                // ffprobe's own complaint starts with the name of the file already.
                let (name, reason) = (path.display().to_string(), e.to_string());
                let reason = reason.strip_prefix(&format!("{name}: ")).unwrap_or(&reason);
                self.notes.push(format!("skipped {name}: {reason}"));
                false
            }
        }
    }

    /// Start the nearest file that will play, trying `from` first and going on `step` files
    /// at a time. Only `from` itself starts at `at` seconds. Returns `false` when no file that
    /// way will play.
    fn start_from(&mut self, from: isize, step: isize, mut at: f64) -> bool {
        let mut index = from;
        while (0..self.files.len() as isize).contains(&index) {
            if self.start(index as usize, at) {
                return true;
            }
            index += step;
            at = 0.0;
        }
        false
    }

    /// Where in the file the sound is, in seconds.
    fn position(&self) -> f64 {
        let position = self.clock.now().unwrap_or(0.0).max(0.0);
        self.duration.map_or(position, |end| position.min(end))
    }

    fn seek_by(&mut self, seconds: f64) {
        // Not into the very end of the file: that would be the next file, by a slow route.
        let last = self
            .duration
            .map_or(f64::INFINITY, |end| (end - 1.0).max(0.0));
        let to = (self.position() + seconds).clamp(0.0, last);
        if self.audio.play(&self.files[self.index], to).is_ok() {
            self.clock.seek(to);
            self.analyzer.reset();
        }
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.audio.set_paused(self.paused);
        if self.paused {
            self.clock.pause();
        } else {
            self.clock.resume();
        }
    }

    fn change_volume(&mut self, up: bool) {
        self.volume = if up {
            (self.volume + VOLUME_STEP).min(100)
        } else {
            self.volume.saturating_sub(VOLUME_STEP)
        };
        self.audio.set_volume(self.volume);
    }

    /// Go to the next file that will play. Returns `false` at the end of the list.
    fn next(&mut self) -> bool {
        self.start_from(self.index as isize + 1, 1, 0.0)
    }

    /// Go back: to the start of this file from well into it, else to the file before.
    fn previous(&mut self) {
        if self.position() < RESTART_AFTER && self.start_from(self.index as isize - 1, -1, 0.0) {
            return;
        }
        self.seek_by(f64::NEG_INFINITY);
    }
}

/// The name of a file without its folder and extension.
fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// A length of time as minutes and seconds, with hours when there are any.
fn clock_text(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The right-hand side of the bar: time, volume, visual, and place in the list.
fn bar_details(deck: &Deck, effect: &str) -> String {
    let mut details = clock_text(deck.position());
    if let Some(duration) = deck.duration {
        details += &format!(" / {}", clock_text(duration));
    }
    details += &format!("   vol {}   {effect}", deck.volume);
    if deck.files.len() > 1 {
        details += &format!("   {}/{}", deck.index + 1, deck.files.len());
    }
    details
}

/// Draw the bar: a line showing how far through the file the sound is, and under it the title
/// and the details.
fn draw_bar(term: &mut Term, bar: PanelId, deck: &Deck, effect: &str) {
    let (cols, rows) = term.size();
    if rows < 2 {
        term.hide_panel(bar);
        return;
    }
    term.place_panel(bar, 0, rows - 2, cols, 2);

    let played = deck
        .duration
        .map_or(0.0, |duration| deck.position() / duration);
    let played = (played * f64::from(cols)).round() as usize;
    term.panel_text(bar, 0, 0, &"━".repeat(played.min(cols as usize)), PLAYED);
    let to_play = (cols as usize).saturating_sub(played);
    term.panel_text(bar, played as u32, 0, &"─".repeat(to_play), TO_PLAY);

    let state = if deck.paused { "‖" } else { "▶" };
    term.panel_text(bar, 1, 1, &format!("{state} {}", deck.title), TITLE);
    // The details go on last, over the end of a title too long for the bar.
    let details = format!("   {} ", bar_details(deck, effect));
    let width = details.chars().count() as u32;
    term.panel_text(bar, cols.saturating_sub(width), 1, &details, DETAIL);
}

/// Changes the visual by itself. Each one is shown for a time, and the change is then held
/// back a little for a beat to land on. Every visual has its turn before any comes again.
struct Auto {
    on: bool,
    /// Seconds each visual is shown.
    every: f32,
    /// Seconds the visual now showing has been shown, not counting pauses.
    shown: f32,
    /// The count of beats when last looked at.
    beats: u64,
    /// The visuals still to come this time round. The next one is last.
    to_come: Vec<usize>,
    /// What the order of each round is worked out from.
    chance: u32,
}

impl Auto {
    /// `every` is the time asked for, if any was: then it starts switched on. `seed` sets
    /// the order the visuals come in.
    fn new(every: Option<f64>, seed: u32) -> Self {
        Self {
            on: every.is_some(),
            every: every.map_or(AUTO_EVERY, |seconds| seconds as f32),
            shown: 0.0,
            beats: 0,
            to_come: Vec::new(),
            // The numbers below never leave zero once they are there.
            chance: seed | 1,
        }
    }

    /// Switch it on or off. Either way the visual showing starts its time again.
    fn toggle(&mut self) {
        self.on = !self.on;
        self.shown = 0.0;
    }

    /// The visual showing has just been changed, by this or by a key.
    fn restart(&mut self) {
        self.shown = 0.0;
    }

    /// Whether it is time for the next visual, now that the one showing has been shown for
    /// `dt` more seconds and the count of beats stands at `beats`.
    fn due(&mut self, dt: f32, beats: u64) -> bool {
        let beat = beats > self.beats;
        self.beats = beats;
        if !self.on {
            return false;
        }
        self.shown += dt;
        self.shown >= self.every + AUTO_WAIT || (beat && self.shown >= self.every)
    }

    /// The visual to show after `current`, out of `count`.
    fn pick(&mut self, current: usize, count: usize) -> usize {
        if count < 2 {
            return current;
        }
        loop {
            if self.to_come.is_empty() {
                // A new round: all of them, shuffled by swapping each in turn with one
                // picked at random from those before it and itself.
                self.to_come = (0..count).collect();
                for last in (1..count).rev() {
                    self.chance ^= self.chance << 13;
                    self.chance ^= self.chance >> 17;
                    self.chance ^= self.chance << 5;
                    self.to_come.swap(last, self.chance as usize % (last + 1));
                }
            }
            // The one showing has had its turn, whenever it comes up.
            match self.to_come.pop() {
                Some(next) if next != current => return next,
                _ => {}
            }
        }
    }
}

/// How fast pictures are being drawn.
struct Pace {
    frames: u64,
    draw_total: Duration,
    draw_worst: Duration,
    /// Time spent playing rather than paused.
    playing: Duration,
    /// The line shown on screen, and what it was last worked out from.
    line: String,
    since: Instant,
    frames_then: u64,
    draw_then: Duration,
}

impl Pace {
    fn new() -> Self {
        Self {
            frames: 0,
            draw_total: Duration::ZERO,
            draw_worst: Duration::ZERO,
            playing: Duration::ZERO,
            line: String::new(),
            since: Instant::now(),
            frames_then: 0,
            draw_then: Duration::ZERO,
        }
    }

    /// Count a picture that took `draw` to draw, `step` after the one before.
    fn count(&mut self, draw: Duration, step: Duration) {
        self.frames += 1;
        self.draw_total += draw;
        self.draw_worst = self.draw_worst.max(draw);
        self.playing += step;
        let elapsed = self.since.elapsed();
        if elapsed >= PACE_PERIOD {
            let frames = (self.frames - self.frames_then) as f64;
            let draw = (self.draw_total - self.draw_then).as_secs_f64() * 1e3 / frames;
            let rate = frames / elapsed.as_secs_f64();
            self.line = format!(" {rate:5.1} fps  {draw:4.1} ms ");
            self.since = Instant::now();
            self.frames_then = self.frames;
            self.draw_then = self.draw_total;
        }
    }
}

/// What happened, printed once the terminal is restored.
pub struct Report {
    files: usize,
    started: usize,
    frames: u64,
    playing: Duration,
    draw_total: Duration,
    draw_worst: Duration,
    blitter: Blitter,
    picture: (usize, usize),
    terminal: (u32, u32),
    sound: String,
    notes: Vec<String>,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rate = if self.playing.is_zero() {
            0.0
        } else {
            self.frames as f64 / self.playing.as_secs_f64()
        };
        let draw_average = if self.frames > 0 {
            self.draw_total.as_secs_f64() * 1e3 / self.frames as f64
        } else {
            0.0
        };
        writeln!(
            f,
            "demors: played {} of {} files, {} pictures at {rate:.1} a second",
            self.started, self.files, self.frames
        )?;
        writeln!(
            f,
            "  {} glyphs: {}x{} sub-pixels in {}x{} cells",
            self.blitter.name(),
            self.picture.0,
            self.picture.1,
            self.terminal.0,
            self.terminal.1,
        )?;
        writeln!(
            f,
            "  draw {draw_average:.1} ms average, {:.1} ms worst",
            self.draw_worst.as_secs_f64() * 1e3
        )?;
        writeln!(f, "  sound: {}", self.sound)?;
        self.notes
            .iter()
            .try_for_each(|note| writeln!(f, "note: {note}"))
    }
}

/// Play the files of `options` in turn, each with a visual. `notes` are added to and end up
/// in the report.
pub fn run(options: &Options, mut notes: Vec<String>) -> Result<Report> {
    // The sound device is opened before the terminal is taken over, so that anything the
    // sound libraries print lands on an ordinary screen.
    let clock = Clock::new();
    let audio = if options.audio {
        Audio::open(clock.reporter()).unwrap_or_else(|e| {
            notes.push(format!("no sound: {e}"));
            Audio::open_silent(clock.reporter())
        })
    } else {
        Audio::open_silent(clock.reporter())
    };
    audio.set_volume(options.volume);

    let mut term = Term::new()?;
    let blitter = crate::choose_blitter(&mut term, options.blitter, &mut notes);
    let bar = term.add_panel()?;
    let mut effects = effects::all();
    let mut effect = options
        .effect
        .as_deref()
        .and_then(|name| effects.iter().position(|effect| effect.name() == name))
        .unwrap_or(0);
    // The time of day in nanoseconds is as good a seed as any: a different order each run.
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0x9E37_79B9, |since| since.subsec_nanos());
    let mut auto = Auto::new(options.auto, seed);

    let mut deck = Deck {
        files: &options.paths,
        index: 0,
        title: String::new(),
        duration: None,
        analyzer: Analyzer::new(audio.rate()),
        audio,
        clock,
        paused: false,
        volume: options.volume,
        heard: vec![false; options.paths.len()],
        notes,
    };
    if !deck.start_from(0, 1, options.start) {
        drop(term);
        return Err(format!("nothing could be played: {}", deck.notes.join("; ")).into());
    }

    let (sub_x, sub_y) = blitter.subpixels();
    let fresh_canvas = |term: &Term| {
        let (cols, rows) = term.size();
        Canvas::new((cols * sub_x) as usize, (rows * sub_y) as usize)
    };
    let pixel_aspect = |term: &Term| {
        let (cell_w, cell_h) = term.cell_pixels().unwrap_or(DEFAULT_CELL_PX);
        (cell_w as f32 / sub_x as f32) / (cell_h as f32 / sub_y as f32)
    };
    let mut canvas = fresh_canvas(&term);
    let mut rgba = vec![0u8; canvas.pixels().len() * 4];
    let mut sound_window = vec![0.0f32; deck.analyzer.input_len()];

    let period = Duration::from_secs_f64(1.0 / options.fps_cap.unwrap_or(DEFAULT_FPS));
    let mut pace = Pace::new();
    let mut show_pace = options.stats;
    let mut bar_pinned = false;
    let mut bar_until = Instant::now() + BAR_LINGER;
    let mut last_frame = Instant::now();
    // While paused, the screen is drawn again only when something on it has changed, and the
    // visual itself only when it has to start afresh.
    let mut stale = true;
    let mut afresh = false;

    'play: loop {
        let frame_start = Instant::now();
        while let Some(key) = term.poll() {
            match key {
                Key::Char('q' | 'Q') | Key::Eof => break 'play,
                Key::Char(' ') => deck.toggle_pause(),
                Key::Char('v' | 'V') => {
                    effect = (effect + 1) % effects.len();
                    afresh = true;
                    auto.restart();
                }
                Key::Char('a' | 'A') => auto.toggle(),
                Key::Char('n' | 'N') => {
                    deck.next();
                }
                Key::Char('p' | 'P') => deck.previous(),
                Key::Left => deck.seek_by(-SEEK_STEP),
                Key::Right => deck.seek_by(SEEK_STEP),
                Key::Up => deck.change_volume(true),
                Key::Down => deck.change_volume(false),
                Key::Char('i' | 'I') => bar_pinned = !bar_pinned,
                Key::Char('s' | 'S') => show_pace = !show_pace,
                Key::Resize => {
                    term.refresh()?;
                    canvas = fresh_canvas(&term);
                    rgba.resize(canvas.pixels().len() * 4, 0);
                    afresh = true;
                }
                Key::Char(_) | Key::Other => continue,
            }
            stale = true;
            if key != Key::Resize {
                bar_until = Instant::now() + BAR_LINGER;
            }
        }

        match deck.audio.failure() {
            Some(Failure::Device(reason)) => {
                deck.notes
                    .push(format!("the sound device failed: {reason}"));
                break;
            }
            Some(Failure::NoSound) => {
                let file = deck.files[deck.index].display();
                deck.notes
                    .push(format!("skipped {file}: {}", Failure::NoSound));
                if !deck.next() {
                    break;
                }
                bar_until = Instant::now() + BAR_LINGER;
            }
            None if deck.audio.ended() => {
                if !deck.next() {
                    break;
                }
                bar_until = Instant::now() + BAR_LINGER;
            }
            None => {}
        }

        if deck.paused && !stale {
            last_frame = frame_start;
            thread::sleep(IDLE_POLL);
            continue;
        }
        let step = frame_start.duration_since(last_frame);
        last_frame = frame_start;
        let draw_start = Instant::now();

        if !deck.paused || afresh {
            // No time passes while paused: the visual is drawn as it stands.
            let dt = if deck.paused {
                0.0
            } else {
                step.as_secs_f32().min(MAX_STEP)
            };
            afresh = false;
            match deck.clock.now() {
                Some(now) => deck.audio.window(now + LOOKAHEAD, &mut sound_window),
                None => sound_window.fill(0.0),
            }
            let sound = deck.analyzer.update(&sound_window, dt);
            if auto.due(dt, sound.beats) {
                effect = auto.pick(effect, effects.len());
                auto.restart();
            }
            let scene = Scene {
                dt,
                sound,
                pixel_aspect: pixel_aspect(&term),
            };
            effects[effect].draw(&mut canvas, &scene);
        }

        canvas.write_rgba(&mut rgba);
        let (width, height) = (canvas.width() as u32, canvas.height() as u32);
        if width > 0 && height > 0 {
            term.blit(&rgba, width, height, 0, 0, blitter)?;
        }
        if bar_pinned || deck.paused || Instant::now() < bar_until {
            let mut visual = effects[effect].name().to_string();
            if auto.on {
                visual += " auto";
            }
            draw_bar(&mut term, bar, &deck, &visual);
        } else {
            term.hide_panel(bar);
        }
        if show_pace {
            term.put_text(0, 0, &pace.line);
        }
        term.render()?;
        stale = false;
        if !deck.paused {
            pace.count(draw_start.elapsed(), step);
        }

        if let Some(rest) = period.checked_sub(frame_start.elapsed()) {
            thread::sleep(rest);
        }
    }

    let sound = deck.audio.summary();
    let terminal = term.size();
    drop(term); // restore the terminal before anything is printed
    Ok(Report {
        files: deck.files.len(),
        started: deck.heard.iter().filter(|&&heard| heard).count(),
        frames: pace.frames,
        playing: pace.playing,
        draw_total: pace.draw_total,
        draw_worst: pace.draw_worst,
        blitter,
        picture: (canvas.width(), canvas.height()),
        terminal,
        sound,
        notes: deck.notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_visual_changes_by_itself_only_when_that_is_switched_on() {
        let mut auto = Auto::new(None, 1);
        assert!(!auto.on);
        assert!(!auto.due(1000.0, 5));
        // Switched on with the key, it uses the usual time.
        auto.toggle();
        assert!(auto.on);
        assert_eq!(auto.every, AUTO_EVERY);
        assert!(!auto.due(AUTO_EVERY - 1.0, 5));
        // Asked for on the command line, it starts switched on with the time given.
        let auto = Auto::new(Some(7.0), 1);
        assert!(auto.on);
        assert_eq!(auto.every, 7.0);
    }

    #[test]
    fn a_change_of_visual_waits_a_little_for_a_beat() {
        let mut auto = Auto::new(Some(10.0), 1);
        // Beats before the time is up change nothing.
        assert!(!auto.due(9.0, 1));
        assert!(!auto.due(0.5, 2));
        // The time is up, but there is no beat yet.
        assert!(!auto.due(1.0, 2));
        assert!(auto.due(0.1, 3), "it did not change on the beat");

        // With no beat at all, it changes anyway a little later.
        auto.restart();
        assert!(!auto.due(10.0 + AUTO_WAIT - 0.1, 3));
        assert!(auto.due(0.2, 3), "it waited for ever");

        // Switching it off and on again starts the time afresh.
        auto.toggle();
        auto.toggle();
        assert!(!auto.due(9.0, 9));
    }

    #[test]
    fn every_visual_has_its_turn_before_any_comes_again() {
        for seed in [1, 2, 0xDEAD_BEEF, 0] {
            let mut auto = Auto::new(Some(10.0), seed);
            let mut current = 3;
            let mut orders = Vec::new();
            for _ in 0..4 {
                // A round is all thirteen, but for the one showing when it starts if that
                // comes up first.
                let mut round = Vec::new();
                loop {
                    let next = auto.pick(current, 13);
                    assert_ne!(next, current, "the same visual twice running");
                    assert!(next < 13);
                    round.push(next);
                    current = next;
                    if auto.to_come.is_empty() {
                        break;
                    }
                }
                let mut seen = round.clone();
                seen.sort_unstable();
                seen.dedup();
                assert_eq!(seen.len(), round.len(), "a visual twice in {round:?}");
                assert!(round.len() >= 12, "a short round: {round:?}");
                orders.push(round);
            }
            assert_ne!(
                orders[0], orders[1],
                "the same order twice with seed {seed}"
            );
        }
        // With one visual there is nothing to change to, and with two it alternates.
        let mut auto = Auto::new(Some(10.0), 7);
        assert_eq!(auto.pick(0, 1), 0);
        assert_eq!(auto.pick(0, 2), 1);
        assert_eq!(auto.pick(1, 2), 0);
        assert_eq!(auto.pick(0, 2), 1);
    }

    #[test]
    fn times_read_as_minutes_and_seconds() {
        assert_eq!(clock_text(0.0), "0:00");
        assert_eq!(clock_text(65.9), "1:05");
        assert_eq!(clock_text(600.0), "10:00");
        assert_eq!(clock_text(3725.0), "1:02:05");
        assert_eq!(clock_text(-3.0), "0:00");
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

    #[test]
    fn the_report_says_what_was_played_and_how_fast() {
        let report = Report {
            files: 5,
            started: 2,
            frames: 600,
            playing: Duration::from_secs(10),
            draw_total: Duration::from_millis(2400),
            draw_worst: Duration::from_millis(12),
            blitter: Blitter::Sextant,
            picture: (380, 150),
            terminal: (190, 50),
            sound: "alsa:default, 48000 Hz, 30 ms latency".into(),
            notes: vec!["skipped a.txt: there is no sound in it".into()],
        };
        let expected = "\
demors: played 2 of 5 files, 600 pictures at 60.0 a second
  sextant glyphs: 380x150 sub-pixels in 190x50 cells
  draw 4.0 ms average, 12.0 ms worst
  sound: alsa:default, 48000 Hz, 30 ms latency
note: skipped a.txt: there is no sound in it
";
        assert_eq!(report.to_string(), expected);
    }
}
