//! Sound, decoded and played inside this process.
//!
//! An `ffmpeg` child decodes a file to raw samples. A reader thread moves them into a queue,
//! and the sound device takes them out again as fast as it plays them. How many it has taken
//! is the position of the sound: that steers the media clock, so pictures follow what is
//! heard. The last second or so of played sound is kept, so that effects can react to it.
//!
//! A second file can be lined up behind the one that plays. It is decoded into a queue of
//! its own, and when the first runs out the device goes on from that queue in the same
//! buffer: the two are joined with nothing between them.
//!
//! What plays need not be a file on disk. For a track on the net, what the decoder is to
//! read has to be found first, which can take seconds. That is done on the thread that goes
//! on to read the samples, so that whoever started the track does not wait for it.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read};
use std::panic;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, OutputCallbackInfo, Sample, SampleFormat, SizedSample};

use crate::clock::{Clock, Reporter};
use crate::media::{Input, PcmPipe};
use crate::{NAME, Result};

/// What is said of something that had to be found, when what looked for it fell over.
const FELL_OVER: &str = "it could not be looked for";

/// Finds what the decoder is to read for something that is not a file on disk. It is
/// handed a way to ask whether the answer is still wanted, and may give up when it is not.
/// An `Err` says why nothing was found, in a few words.
pub type Find = Box<dyn FnOnce(&dyn Fn() -> bool) -> std::result::Result<Input, String> + Send>;

/// Tells a file on disk from what has to be found first, by where it is: `None` for a
/// file, and for anything else the way to find it.
pub type Finder = Arc<dyn Fn(&Path) -> Option<Find> + Send + Sync>;

/// Samples per frame. Sound is stereo all the way from the decoder to the device callback.
pub const CHANNELS: usize = 2;

/// How much sound the reader keeps queued ahead of the device, in seconds. The decoder runs far
/// faster than playback, so this only has to cover a hiccup in reading.
const QUEUE_SECONDS: f64 = 0.5;

/// How much sound is kept queued of what had to be found first, in seconds: a stream on
/// the net. Its decoder does not deliver at an even pace. What is sent as it happens comes
/// five seconds at a time, and between two of those the decoder reads the list of them
/// anew, which is a megabyte for an hour of YouTube and takes a second or two. With half
/// a second queued, the sound ran dry at that two to four times a minute.
const STREAM_QUEUE_SECONDS: f64 = 10.0;

/// Sound that must be queued before a file starts to play, in seconds, so that its first
/// buffer is not cut short by a decoder that has only just begun to deliver.
const PREFILL_SECONDS: f64 = 0.04;

/// Frames read from the decoder at a time.
const READ_FRAMES: usize = 4096;

/// Frames of played sound kept for analysis: about 1.4 seconds at 48 kHz.
const HISTORY_FRAMES: usize = 1 << 16;

/// Share of each buffer's delay blended into the average given in the summary.
const LATENCY_BLEND: f64 = 0.05;

/// A device that has reported an error, and has not asked for sound for this long since, has
/// stopped. An error alone does not mean that: the PulseAudio plugin for ALSA reports a burst
/// of them while a stream is still being set up, and then plays.
const DEVICE_STALL: Duration = Duration::from_millis(500);

/// Sample rate of the output that plays to nobody.
const SILENT_RATE: u32 = 48_000;

/// How often the output that plays to nobody takes samples.
const SILENT_PERIOD: Duration = Duration::from_millis(10);

/// The most frames the output that plays to nobody takes at once, however late it is.
const SILENT_MAX_FRAMES: usize = SILENT_RATE as usize / 10;

/// Where a file stands against the count of frames handed to the device: the frame counted
/// `base` is the one at `origin` seconds of the file.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Timeline {
    origin: f64,
    base: u64,
}

impl Timeline {
    /// The media time of the frame counted `count`, at `rate` frames a second.
    fn time_of(self, count: u64, rate: u32) -> f64 {
        self.origin + (count as f64 - self.base as f64) / f64::from(rate)
    }

    /// The count of the frame at `media_time`. It is below nought for a time that far before
    /// the first frame ever handed over.
    fn count_at(self, media_time: f64, rate: u32) -> i64 {
        self.base as i64 + ((media_time - self.origin) * f64::from(rate)).round() as i64
    }
}

/// What a decoder has delivered of a file and the device has not taken yet.
struct Feed {
    /// Interleaved stereo samples waiting for the device.
    queue: VecDeque<f32>,
    /// The number of the decode that fills the queue. A reader with a number that no feed
    /// has any more has been replaced.
    generation: u64,
    /// The decoder has delivered everything in the file.
    decoded_all: bool,
    /// Why there was nothing for a decoder to read, if what plays had to be found first
    /// and was not.
    lost: Option<String>,
    /// More is kept queued than of a file: this is a stream on the net.
    deep: bool,
}

impl Feed {
    fn new(generation: u64) -> Self {
        Self {
            queue: VecDeque::new(),
            generation,
            decoded_all: false,
            lost: None,
            deep: false,
        }
    }

    /// How long the queue is let get, in seconds of sound.
    fn depth(&self) -> f64 {
        if self.deep {
            STREAM_QUEUE_SECONDS
        } else {
            QUEUE_SECONDS
        }
    }

    /// Whether there is enough to begin on: `prefill` samples, or all of a file that has
    /// fewer. A file with no sound in it is never ready.
    fn ready(&self, prefill: usize) -> bool {
        self.queue.len() >= prefill || (self.decoded_all && !self.queue.is_empty())
    }
}

struct State {
    /// The file that is playing.
    feed: Feed,
    /// The file lined up to play after it, with nothing between the two.
    next: Option<Feed>,
    /// The emptied feed of the file before, from a join until the owner of the sound clears
    /// it away. The thread of the device does not give memory back.
    spent: Option<Feed>,
    /// Counts decodes, so that each has a number of its own.
    decodes: u64,
    /// Frames handed to the device since the sound was last stopped. The sound kept for
    /// analysis is laid down by this count, and not by how far into a file a frame is: that
    /// starts again with every file, and the sound that is kept must not. Going from one
    /// file into the next does not start this count again.
    handed: u64,
    /// Where the file that is playing stands against that count.
    line: Timeline,
    /// Where the file before it stood, for as long as the clock goes by that one: from the
    /// buffer that goes over to the next file until the owner of the sound has taken the
    /// clock over too. The device plays what it is handed a little later, so the end of the
    /// file before is still to be heard when the first of the next has been handed over.
    leaving: Option<Timeline>,
    paused: bool,
    /// The gain asked for, and the gain the last buffer ended on. A buffer ramps from the
    /// second to the first.
    gain: f32,
    gain_now: f32,
    /// The next position reported does not continue from the one before.
    resync: bool,
    /// When the last frame of the file will have been heard, if nothing follows it.
    ended_at: Option<Instant>,
    /// The most recent frames handed to the device, each at its position modulo the length.
    history: Box<[[f32; CHANNELS]]>,
    /// Average delay between handing a frame to the device and hearing it, in seconds.
    latency: Option<f64>,
    /// Times the device wanted sound in the middle of a file and the queue was empty.
    starved: u64,
    /// Times the device itself reported that it ran dry.
    xruns: u64,
    /// The last error the device reported, and when it last asked for sound.
    device_error: Option<String>,
    last_asked: Instant,
    /// Review harness: every file asked for, by the number of its decode, with where in
    /// the file it was asked to start.
    #[cfg(test)]
    review_log: Vec<(u64, std::path::PathBuf, f64)>,
    /// Review harness: an output that decodes nothing does not make out that a file has
    /// begun. The test queues the sound and hands out the buffers.
    #[cfg(test)]
    review_faithful: bool,
}

impl State {
    /// Frames of the file that is playing handed to the device so far.
    fn played(&self) -> u64 {
        self.handed - self.line.base
    }

    /// The feed that the decode numbered `generation` fills, if it is still wanted.
    fn feed_of(&mut self, generation: u64) -> Option<&mut Feed> {
        if self.feed.generation == generation {
            Some(&mut self.feed)
        } else {
            self.next
                .as_mut()
                .filter(|next| next.generation == generation)
        }
    }

    /// Go over to the file that was lined up. Its first frame is the one counted `base`.
    fn join(&mut self, base: u64) {
        let Some(next) = self.next.take() else {
            return;
        };
        self.spent = Some(std::mem::replace(&mut self.feed, next));
        // The clock is not taken along. It tells what is heard, and for a moment yet that is
        // the file before.
        self.leaving.get_or_insert(self.line);
        self.line = Timeline { origin: 0.0, base };
    }

    /// The timeline the clock goes by.
    fn clock_line(&self) -> Timeline {
        self.leaving.unwrap_or(self.line)
    }
}

/// What the reader thread, the device thread and the owner of an [`Audio`] have in common.
struct Shared {
    state: Mutex<State>,
    /// Signalled when a queue may have room again, and when a reader has been replaced. Two
    /// readers can be waiting, one for each file, so it is always all of them that are woken.
    room: Condvar,
    rate: u32,
}

impl Shared {
    fn new(rate: u32) -> Self {
        let state = State {
            feed: Feed::new(0),
            next: None,
            spent: None,
            decodes: 0,
            handed: 0,
            line: Timeline {
                origin: 0.0,
                base: 0,
            },
            leaving: None,
            paused: false,
            gain: 1.0,
            gain_now: 1.0,
            resync: true,
            ended_at: None,
            history: vec![[0.0; CHANNELS]; HISTORY_FRAMES].into_boxed_slice(),
            latency: None,
            starved: 0,
            xruns: 0,
            device_error: None,
            last_asked: Instant::now(),
            #[cfg(test)]
            review_log: Vec::new(),
            #[cfg(test)]
            review_faithful: false,
        };
        Self {
            state: Mutex::new(state),
            room: Condvar::new(),
            rate,
        }
    }

    /// The device thread takes this lock for every buffer, so a panic on another thread must
    /// not take the sound down with it. Nothing in the state is left half-updated by one.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn seconds(&self, frames: u64) -> f64 {
        frames as f64 / f64::from(self.rate)
    }

    fn samples_in(&self, seconds: f64) -> usize {
        (seconds * f64::from(self.rate)) as usize * CHANNELS
    }

    /// Fill `out`, interleaved stereo, with the sound to be heard next, and account for it.
    ///
    /// `latency` is the delay in seconds from now until the first frame of `out` is heard.
    /// The sound device's thread calls this for every buffer the device wants.
    fn render(&self, out: &mut [f32], latency: f64, reporter: &Reporter) {
        let wanted = out.len() / CHANNELS;
        let prefill = self.samples_in(PREFILL_SECONDS);
        let mut guard = self.lock();
        let state = &mut *guard;
        state.last_asked = Instant::now();

        // A pause lets one more buffer through while the gain ramps down to zero: a waveform
        // cut off in mid-swing is heard as a click.
        let target = if state.paused { 0.0 } else { state.gain };
        let holding = state.paused && state.gain_now == 0.0;
        let primed =
            state.played() > 0 || state.feed.decoded_all || state.feed.queue.len() >= prefill;
        // What the file that is playing has for this buffer. If that is the last of it, the
        // file lined up behind it fills the rest, once it has enough to begin on.
        let here = if holding || !primed {
            0
        } else {
            wanted.min(state.feed.queue.len() / CHANNELS)
        };
        let there = match &state.next {
            Some(next)
                if !holding && here < wanted && state.feed.decoded_all && next.ready(prefill) =>
            {
                (wanted - here).min(next.queue.len() / CHANNELS)
            }
            _ => 0,
        };
        let take = here + there;

        let first = state.handed;
        let step = (target - state.gain_now) / take.max(1) as f32;
        let mut gain = state.gain_now;
        let frames = out.as_chunks_mut::<CHANNELS>().0;
        for (index, frame) in frames.iter_mut().take(take).enumerate() {
            if index == here {
                // Only a buffer that takes from the next file gets this far. The gain is
                // left alone: nothing marks the join in what is heard.
                state.join(first + here as u64);
            }
            let left = state.feed.queue.pop_front().unwrap_or_default();
            let right = state.feed.queue.pop_front().unwrap_or_default();
            // Analysis gets the sound as it was recorded, whatever the volume is set to.
            state.history[(first as usize + index) % HISTORY_FRAMES] = [left, right];
            gain += step;
            *frame = [left * gain, right * gain];
        }
        out[take * CHANNELS..].fill(0.0);
        if take > 0 {
            state.gain_now = target;
        }
        state.handed += take as u64;
        state.latency = Some(match state.latency {
            Some(average) => average + LATENCY_BLEND * (latency - average),
            None => latency,
        });

        // The clock is told while the state is held, so that the owner of the sound can take
        // the clock over to another file without a time of the file before coming in after.
        if take > 0 {
            let media_time = state.clock_line().time_of(first, self.rate) - latency;
            if std::mem::take(&mut state.resync) {
                reporter.restart(media_time);
            } else {
                reporter.report(media_time);
            }
        }
        if take < wanted && !state.paused {
            if !state.feed.decoded_all {
                // The queue ran dry. The clock runs on without the sound meanwhile, so the
                // next position is a fresh start for it. A file that has only just begun,
                // at a join or anywhere else, is not counted as having run dry.
                if !state.resync && first > state.line.base {
                    state.starved += 1;
                }
                state.resync = true;
            } else if state.next.as_ref().is_some_and(|next| !next.decoded_all) {
                // The file is over and the one lined up has too little to begin on yet.
                // There is silence until it has, and then a fresh start for the clock.
                state.resync = true;
            } else {
                // The file is over, and nothing follows it: none is lined up, or the one
                // that is has no sound in it.
                let tail = Duration::from_secs_f64(latency + self.seconds(take as u64));
                state.ended_at.get_or_insert(Instant::now() + tail);
            }
        }
        drop(guard);

        self.room.notify_all();
    }

    /// Queue the samples of the decode numbered `generation`, waiting while its queue is
    /// full. Returns `false` once that decode has been replaced or dropped, and its samples
    /// are no longer wanted.
    fn push(&self, generation: u64, samples: &[f32]) -> bool {
        let mut state = self.lock();
        loop {
            let Some(feed) = state.feed_of(generation) else {
                return false;
            };
            if feed.queue.len() < self.samples_in(feed.depth()) {
                feed.queue.extend(samples);
                return true;
            }
            state = self
                .room
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn finish_decoding(&self, generation: u64) {
        if let Some(feed) = self.lock().feed_of(generation) {
            feed.decoded_all = true;
        }
    }

    /// Note that there was nothing for the decode numbered `generation` to read, and why.
    /// It is over then, with no sound delivered.
    fn lose(&self, generation: u64, reason: String) {
        if let Some(feed) = self.lock().feed_of(generation) {
            feed.lost = Some(reason);
            feed.decoded_all = true;
        }
    }

    /// Copy the frames that end at `media_time` into `out`, interleaved stereo: the sound heard
    /// just before that moment. A moment the device has not been given sound for yet is taken
    /// as the latest one it has. Frames that are not kept come out as silence. The time is
    /// one of the file the clock goes by, and what is copied may reach back into the file
    /// that was joined to it, or on into the one that follows.
    fn window(&self, media_time: f64, out: &mut [f32]) {
        let state = self.lock();
        let frames = (out.len() / CHANNELS) as i64;
        let handed = state.handed as i64;
        let end = state.clock_line().count_at(media_time, self.rate);
        let end = end.min(handed);
        let kept_from = handed - HISTORY_FRAMES as i64;
        for (index, frame) in out.as_chunks_mut::<CHANNELS>().0.iter_mut().enumerate() {
            let position = end - frames + index as i64;
            let kept = position >= 0 && position >= kept_from && position < handed;
            *frame = if kept {
                state.history[position as usize % HISTORY_FRAMES]
            } else {
                [0.0; CHANNELS]
            };
        }
    }

    fn device_trouble(&self, error: &cpal::Error) {
        let mut state = self.lock();
        match error.kind() {
            ErrorKind::Xrun => state.xruns += 1,
            // Neither stops the sound: the stream goes on at ordinary priority, or on the
            // device the system switched to.
            ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {}
            _ => state.device_error = Some(error.to_string()),
        }
    }
}

/// Why there is no sound.
#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// The device stopped taking sound. This holds what it reported.
    Device(String),
    /// The decoder had nothing to give: there is no sound in the file that it can read.
    NoSound,
    /// What plays had to be found before it could be decoded, and was not. This holds why.
    NotFound(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device(error) => write!(f, "the sound device failed ({error})"),
            Self::NoSound => f.write_str("ffmpeg found no sound to decode"),
            Self::NotFound(reason) => f.write_str(reason),
        }
    }
}

/// What a decode has in common with the thread that reads for it.
#[derive(Default)]
struct Hold {
    /// The `ffmpeg` process. There is none yet while what it is to read is being found, and
    /// there never is one if that is not found.
    pipe: Mutex<Option<PcmPipe>>,
    /// Nobody wants this decode any more.
    gone: AtomicBool,
}

impl Hold {
    /// A thread that falls over while it holds this leaves the process where it was.
    fn pipe(&self) -> MutexGuard<'_, Option<PcmPipe>> {
        self.pipe.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A decode in progress: the `ffmpeg` process and the thread reading from it.
struct Decode {
    hold: Arc<Hold>,
    reader: Option<JoinHandle<()>>,
}

impl Drop for Decode {
    fn drop(&mut self) {
        self.hold.gone.store(true, Ordering::SeqCst);
        let Some(mut pipe) = self.hold.pipe().take() else {
            // What it was to read is still being found, which can take seconds more, and
            // nobody is to wait for that. The thread finds that it is not wanted when it
            // next looks, and ends by itself, having started nothing.
            return;
        };
        // The reader is either reading, which ends when the decoder dies, or waiting for room
        // in its queue. Whoever drops a decode has ended that wait first, by taking the queue
        // away and waking the readers: `Audio::stop` and `Audio::drop_next` do.
        pipe.stop();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// What takes the samples. It is held only to keep it running.
enum Output {
    Device {
        _stream: cpal::Stream,
    },
    Silent {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    },
    /// Nothing takes the samples, and nothing is decoded either. See [`Audio::open_deaf`].
    #[cfg(test)]
    Deaf,
}

impl Drop for Output {
    fn drop(&mut self) {
        if let Self::Silent { stop, thread } = self {
            stop.store(true, Ordering::Relaxed);
            if let Some(thread) = thread.take() {
                let _ = thread.join();
            }
        }
    }
}

/// A sound output, and the file playing through it.
pub struct Audio {
    shared: Arc<Shared>,
    decode: Option<Decode>,
    /// The decode of the file lined up to play next. Once the sound has gone over to that
    /// file, it stays here until the clock has too.
    next_decode: Option<Decode>,
    _output: Output,
    device: String,
    /// Tells what has to be found before it can be decoded, and finds it. Without one,
    /// everything is a file on disk.
    finder: Option<Finder>,
}

impl Audio {
    /// Open the default sound device. Nothing is heard until `play`.
    pub fn open(reporter: Reporter) -> Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("there is no sound device")?;
        let name = device
            .id()
            .map_or_else(|_| "a nameless device".into(), |id| id.to_string());
        let supported = device.default_output_config()?;
        let config = supported.config();
        let shared = Arc::new(Shared::new(config.sample_rate));

        let stream = match supported.sample_format() {
            SampleFormat::F32 => build_stream::<f32>(&device, config, &shared, reporter),
            SampleFormat::F64 => build_stream::<f64>(&device, config, &shared, reporter),
            SampleFormat::I8 => build_stream::<i8>(&device, config, &shared, reporter),
            SampleFormat::I16 => build_stream::<i16>(&device, config, &shared, reporter),
            SampleFormat::I24 => build_stream::<cpal::I24>(&device, config, &shared, reporter),
            SampleFormat::I32 => build_stream::<i32>(&device, config, &shared, reporter),
            SampleFormat::I64 => build_stream::<i64>(&device, config, &shared, reporter),
            SampleFormat::U8 => build_stream::<u8>(&device, config, &shared, reporter),
            SampleFormat::U16 => build_stream::<u16>(&device, config, &shared, reporter),
            SampleFormat::U24 => build_stream::<cpal::U24>(&device, config, &shared, reporter),
            SampleFormat::U32 => build_stream::<u32>(&device, config, &shared, reporter),
            SampleFormat::U64 => build_stream::<u64>(&device, config, &shared, reporter),
            other => {
                return Err(format!(
                    "the sound device takes {other} samples, which {NAME} cannot make"
                )
                .into());
            }
        }?;
        stream.play()?;

        Ok(Self {
            shared,
            decode: None,
            next_decode: None,
            _output: Output::Device { _stream: stream },
            device: name,
            finder: None,
        })
    }

    /// An output that takes samples at the pace a device would, and plays them to nobody.
    pub fn open_silent(reporter: Reporter) -> Self {
        let shared = Arc::new(Shared::new(SILENT_RATE));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (shared, stop) = (Arc::clone(&shared), Arc::clone(&stop));
            thread::spawn(move || run_silent(&shared, &reporter, &stop))
        };
        Self {
            shared,
            decode: None,
            next_decode: None,
            _output: Output::Silent {
                stop,
                thread: Some(thread),
            },
            device: "no device".into(),
            finder: None,
        }
    }

    /// An output for tests of what goes on around the sound: which file is played next, and
    /// when. Nothing takes its samples and nothing is decoded, so no file has to be there
    /// and no `ffmpeg` either. A file that is played counts as having begun, and stays where
    /// it is until the test says otherwise with `pretend_decoded` and `hand_over`.
    #[cfg(test)]
    pub fn open_deaf() -> Self {
        Self {
            shared: Arc::new(Shared::new(SILENT_RATE)),
            decode: None,
            next_decode: None,
            _output: Output::Deaf,
            device: "no device".into(),
            finder: None,
        }
    }

    /// Have `finder` tell what is no file on disk, and find what the decoder is to read
    /// for it. That is asked of it for everything played from now on.
    pub fn find_with(&mut self, finder: Finder) {
        self.finder = Some(finder);
    }

    /// The way to find what the decoder is to read for `path`, if it is no file on disk.
    fn find(&self, path: &Path) -> Option<Find> {
        self.finder.as_ref().and_then(|finder| finder(path))
    }

    /// Whether what plays is still being found: it is no file on disk, and there is
    /// nothing for a decoder to read yet.
    #[cfg(test)]
    pub fn finding(&self) -> bool {
        let unfound = |decode: &Decode| decode.hold.pipe().is_none();
        self.decode.as_ref().is_some_and(unfound) && self.shared.lock().feed.lost.is_none()
    }

    /// Start playing the sound of `path` from `start` seconds, in place of whatever was playing.
    ///
    /// For what has to be found first, this starts the finding and comes back at once. If
    /// nothing is found, `failure` says so, and why.
    pub fn play(&mut self, path: &Path, start: f64) -> Result<()> {
        self.stop();
        #[cfg(test)]
        if matches!(self._output, Output::Deaf) {
            // As if the device had taken the first frame of it.
            let mut state = self.shared.lock();
            state.line.origin = start;
            if state.review_faithful {
                state.gain_now = if start > 0.0 { 0.0 } else { state.gain };
            } else {
                state.handed = 1;
            }
            let generation = state.feed.generation;
            state
                .review_log
                .push((generation, path.to_path_buf(), start));
            return Ok(());
        }
        let find = self.find(path);
        let pipe = match find {
            Some(_) => None,
            None => Some(PcmPipe::spawn(&Input::file(path), start, self.shared.rate)?),
        };
        let generation = {
            let mut state = self.shared.lock();
            state.line.origin = start;
            // Sound that starts in mid-file is faded in, for the same reason a pause fades out.
            state.gain_now = if start > 0.0 { 0.0 } else { state.gain };
            state.feed.deep = find.is_some();
            // Room for all the queue will hold, so that it does not have to grow by so
            // much while the device waits for the state.
            if find.is_some() {
                let room = self.shared.samples_in(STREAM_QUEUE_SECONDS) + READ_FRAMES * CHANNELS;
                state.feed.queue.reserve(room);
            }
            state.feed.generation
        };
        self.decode = match (pipe, find) {
            (Some(pipe), _) => Some(self.read(pipe, generation)),
            (None, Some(find)) => Some(self.find_and_read(find, start, generation)),
            (None, None) => None,
        };
        Ok(())
    }

    /// Line `path` up to play from its start right after the file that is playing: its first
    /// frame then follows the last frame of that one, with nothing between and no fade. It
    /// takes the place of whatever was lined up before.
    ///
    /// If the file that is playing runs out before this one has sound ready, there is
    /// silence until it has. If this one turns out to have no sound in it, the file that is
    /// playing ends as it would have with nothing lined up.
    ///
    /// Once the sound has gone over to a file, nothing more can be lined up until
    /// `gone_over` has said so.
    pub fn play_next(&mut self, path: &Path) -> Result<()> {
        if !self.drop_next() {
            return Err(
                "the file lined up has begun to play, and the clock has not followed".into(),
            );
        }
        #[cfg(test)]
        let deaf = matches!(self._output, Output::Deaf);
        #[cfg(not(test))]
        let deaf = false;
        let find = if deaf { None } else { self.find(path) };
        let pipe = if deaf || find.is_some() {
            None
        } else {
            Some(PcmPipe::spawn(&Input::file(path), 0.0, self.shared.rate)?)
        };
        // Room for all the queue will hold, so that it does not have to grow while the
        // device waits for the state.
        let mut feed = Feed::new(0);
        feed.deep = find.is_some();
        let room = self.shared.samples_in(feed.depth()) + READ_FRAMES * CHANNELS;
        feed.queue.reserve(room);
        let generation = {
            let mut state = self.shared.lock();
            state.decodes += 1;
            feed.generation = state.decodes;
            state.next = Some(feed);
            // A file that has just run out is not over after all: this one follows it.
            state.ended_at = None;
            #[cfg(test)]
            {
                let generation = state.decodes;
                state.review_log.push((generation, path.to_path_buf(), 0.0));
            }
            state.decodes
        };
        self.next_decode = match (pipe, find) {
            (Some(pipe), _) => Some(self.read(pipe, generation)),
            (None, Some(find)) => Some(self.find_and_read(find, 0.0, generation)),
            (None, None) => None,
        };
        Ok(())
    }

    /// Start a thread that moves what `pipe` decodes into the feed numbered `generation`.
    fn read(&self, mut pipe: PcmPipe, generation: u64) -> Decode {
        let samples = pipe.take_samples().expect("a new pipe has its samples");
        let shared = Arc::clone(&self.shared);
        let reader = thread::spawn(move || read_samples(samples, &shared, generation));
        let hold = Hold {
            pipe: Mutex::new(Some(pipe)),
            gone: AtomicBool::new(false),
        };
        Decode {
            hold: Arc::new(hold),
            reader: Some(reader),
        }
    }

    /// Start a thread that finds what is to be decoded with `find`, decodes it from `start`
    /// seconds, and moves the samples into the feed numbered `generation`. If nothing is
    /// found, or no decoder can be started on it, that feed is told so and is over.
    fn find_and_read(&self, find: Find, start: f64, generation: u64) -> Decode {
        let hold = Arc::new(Hold::default());
        let (shared, theirs) = (Arc::clone(&self.shared), Arc::clone(&hold));
        let reader = thread::spawn(move || {
            // If what looks for it falls over, it was not found, and that is said: with
            // nothing said, whoever waits for the first of its sound would wait for good.
            let looking = panic::AssertUnwindSafe(|| find(&|| !theirs.gone.load(Ordering::SeqCst)));
            let found = panic::catch_unwind(looking).unwrap_or_else(|_| Err(FELL_OVER.into()));
            let samples = {
                // Held while the decoder is started: whoever lets go of this decode
                // either finds the decoder here and stops it, or has said that it is
                // not wanted before one is started.
                let mut pipe = theirs.pipe();
                if theirs.gone.load(Ordering::SeqCst) {
                    return;
                }
                let begun = found.and_then(|input| {
                    PcmPipe::spawn(&input, start, shared.rate).map_err(|e| e.to_string())
                });
                match begun {
                    Ok(mut begun) => {
                        let samples = begun.take_samples().expect("a new pipe has its samples");
                        *pipe = Some(begun);
                        samples
                    }
                    Err(reason) => {
                        drop(pipe);
                        shared.lose(generation, reason);
                        return;
                    }
                }
            };
            read_samples(samples, &shared, generation);
        });
        Decode {
            hold,
            reader: Some(reader),
        }
    }

    /// Let go of the file that was lined up to play next. Returns `false` when it is too
    /// late for that: the device has been handed the first of it, so it is the file that
    /// is playing now, though the clock has not gone over to it yet.
    pub fn drop_next(&mut self) -> bool {
        let dropped = {
            let mut state = self.shared.lock();
            if state.leaving.is_some() {
                return false;
            }
            state.next.take()
        };
        drop(dropped);
        // Its reader may be waiting for room in a queue that is no longer there.
        self.shared.room.notify_all();
        self.next_decode = None;
        true
    }

    /// Whether what is heard has gone over to the file that was lined up. This says so
    /// once. Until then `clock` tells the time of the file before, whose end the device was
    /// still playing, and with this call it is taken over to the time of the new file.
    ///
    /// The clock given must be the one this output reports to.
    pub fn gone_over(&mut self, clock: &mut Clock) -> bool {
        let spent = {
            let mut state = self.shared.lock();
            let Some(leaving) = state.leaving else {
                return false;
            };
            let joined_at = leaving.time_of(state.line.base, self.shared.rate);
            let heard = clock.now().is_some_and(|now| now >= joined_at);
            // A file so short that it is over before the clock gets to it has been heard
            // all the same.
            let over = state.ended_at.is_some_and(|at| Instant::now() >= at);
            if !heard && !over {
                return false;
            }
            // The state is held meanwhile: no buffer can report a time of the old file
            // after this.
            clock.shift(state.line.origin - joined_at);
            state.leaving = None;
            state.spent.take()
        };
        // The file before has nothing left to do. Its queue and its decoder are let go of
        // here, and not on the thread of the device, which must not wait for anything.
        drop(spent);
        self.decode = self.next_decode.take();
        true
    }

    /// Whether any of the file that is playing has gone to the device yet.
    pub fn begun(&self) -> bool {
        self.shared.lock().played() > 0
    }

    /// Whether the decoder has delivered the whole of the file that is playing. What is
    /// left to hear of it is then no more than what waits in the queue.
    pub fn decoded_all(&self) -> bool {
        self.shared.lock().feed.decoded_all
    }

    /// As if the decoder had delivered the whole of the file that is playing.
    #[cfg(test)]
    pub fn pretend_decoded(&self) {
        self.shared.lock().feed.decoded_all = true;
    }

    /// As if what plays had to be found first, and was not, for this reason.
    #[cfg(test)]
    pub fn pretend_lost(&self, reason: &str) {
        let mut state = self.shared.lock();
        state.feed.lost = Some(reason.into());
        state.feed.decoded_all = true;
        state.handed = state.line.base;
    }

    /// As if the first of the file that is playing had gone to the device, or had not yet.
    #[cfg(test)]
    pub fn pretend_begun(&self, begun: bool) {
        let mut state = self.shared.lock();
        state.handed = state.line.base + u64::from(begun);
    }

    /// As if the file had played up to `at` seconds and ended there, and the device had been
    /// handed the first of the file that was lined up. With nothing lined up, nothing
    /// happens.
    #[cfg(test)]
    pub fn hand_over(&self, at: f64) {
        let mut state = self.shared.lock();
        if state.next.is_none() {
            return;
        }
        let handed = state.line.count_at(at, self.shared.rate).max(1) as u64;
        state.join(handed);
        // And one frame of the new file, so that it has begun.
        state.handed = handed + 1;
    }

    /// Stop the current decode, if there is one, and forget what it queued, and the file
    /// that was lined up with it. The output goes on, playing silence, until something else
    /// is played.
    pub fn stop(&mut self) {
        let dropped = {
            let mut state = self.shared.lock();
            state.decodes += 1;
            state.feed.generation = state.decodes;
            state.feed.queue.clear();
            state.feed.decoded_all = false;
            state.feed.lost = None;
            state.feed.deep = false;
            state.handed = 0;
            state.line.base = 0;
            state.leaving = None;
            state.resync = true;
            state.ended_at = None;
            state.history.fill([0.0; CHANNELS]);
            (state.next.take(), state.spent.take())
        };
        drop(dropped);
        self.shared.room.notify_all();
        self.decode = None;
        self.next_decode = None;
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.lock().paused = paused;
    }

    /// Samples a second, for each channel, of the sound this output plays.
    pub fn rate(&self) -> u32 {
        self.shared.rate
    }

    /// Set the volume, in percent of full.
    pub fn set_volume(&self, percent: u8) {
        self.shared.lock().gain = gain_for(percent);
    }

    /// Whether the file has been played to its end, with nothing lined up to follow it.
    /// While the clock has not gone over to the file that is playing, this is not said of
    /// that file: `gone_over` comes first.
    pub fn ended(&self) -> bool {
        let state = self.shared.lock();
        state.leaving.is_none() && state.ended_at.is_some_and(|at| Instant::now() >= at)
    }

    /// Why there is no sound, if something has gone wrong.
    pub fn failure(&self) -> Option<Failure> {
        let state = self.shared.lock();
        if let Some(error) = &state.device_error
            && state.last_asked.elapsed() > DEVICE_STALL
        {
            return Some(Failure::Device(error.clone()));
        }
        if let Some(reason) = &state.feed.lost {
            return Some(Failure::NotFound(reason.clone()));
        }
        (state.feed.decoded_all && state.played() == 0 && state.feed.queue.is_empty())
            .then_some(Failure::NoSound)
    }

    /// Copy the frames that end at `media_time` into `out`, interleaved stereo: the sound heard
    /// just before that moment, at its recorded level. A moment the device has not been given
    /// sound for yet is taken as the latest one it has. Frames that are no longer kept come
    /// out as silence.
    pub fn window(&self, media_time: f64, out: &mut [f32]) {
        self.shared.window(media_time, out);
    }

    /// Let the rest of the file play out for up to `grace`, then stop.
    pub fn finish(self, grace: Duration) {
        let deadline = Instant::now() + grace;
        while !self.ended() && self.failure().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The device and how it behaved, in a line.
    pub fn summary(&self) -> String {
        let state = self.shared.lock();
        let mut summary = format!("{}, {} Hz", self.device, self.shared.rate);
        if let Some(latency) = state.latency {
            summary += &format!(", {:.0} ms latency", latency * 1e3);
        }
        let dry = state.starved + state.xruns;
        match dry {
            0 => {}
            1 => summary += ", ran dry once",
            _ => summary += &format!(", ran dry {dry} times"),
        }
        summary
    }
}

/// Review harness: what the engine holds, for a test outside this file to look at. Not
/// every field is read by one, but all of them are printed when a run fails.
#[cfg(test)]
#[derive(Debug)]
#[expect(dead_code, reason = "printed when a run fails")]
pub struct ReviewPeek {
    pub current: u64,
    pub next: Option<u64>,
    pub leaving: bool,
    pub spent: bool,
    pub ended_at: bool,
    pub handed: u64,
    pub played: u64,
    pub current_done: bool,
    pub current_queued: usize,
    pub paused: bool,
    /// The time, by the clock's timeline, of the frame that is handed over next.
    pub handed_time: f64,
    /// The time, by the clock's timeline, at which the file lined up began, if the clock
    /// has not gone over to it yet.
    pub joined_at: Option<f64>,
}

#[cfg(test)]
impl Audio {
    pub fn review_faithful(&self) {
        self.shared.lock().review_faithful = true;
    }

    pub fn review_peek(&self) -> ReviewPeek {
        let state = self.shared.lock();
        let rate = self.shared.rate;
        ReviewPeek {
            current: state.feed.generation,
            next: state.next.as_ref().map(|next| next.generation),
            leaving: state.leaving.is_some(),
            spent: state.spent.is_some(),
            ended_at: state.ended_at.is_some(),
            handed: state.handed,
            played: state.played(),
            current_done: state.feed.decoded_all,
            current_queued: state.feed.queue.len() / CHANNELS,
            paused: state.paused,
            handed_time: state.clock_line().time_of(state.handed, rate),
            joined_at: state
                .leaving
                .map(|leaving| leaving.time_of(state.line.base, rate)),
        }
    }

    /// The file each decode was asked for, and from where in it.
    pub fn review_asked(&self, generation: u64) -> Option<(std::path::PathBuf, f64)> {
        let state = self.shared.lock();
        let found = state
            .review_log
            .iter()
            .rev()
            .find(|(of, ..)| *of == generation);
        found.map(|(_, path, start)| (path.clone(), *start))
    }

    /// As a decoder would: queue up to `frames` frames for the decode numbered
    /// `generation`, as far as there is room. Returns how many were taken.
    pub fn review_feed(&self, generation: u64, frames: usize) -> usize {
        let full = self.shared.samples_in(QUEUE_SECONDS);
        let mut state = self.shared.lock();
        let Some(feed) = state.feed_of(generation) else {
            return 0;
        };
        let count = frames.min(full.saturating_sub(feed.queue.len()) / CHANNELS);
        feed.queue
            .extend(std::iter::repeat_n(0.25, count * CHANNELS));
        count
    }

    pub fn review_finish(&self, generation: u64) {
        self.shared.finish_decoding(generation);
    }

    /// As the device would: take a buffer. Returns how many frames of sound were in it.
    pub fn review_render(&self, frames: usize, latency: f64, reporter: &Reporter) -> usize {
        let before = self.shared.lock().handed;
        let mut out = vec![0.0; frames * CHANNELS];
        self.shared.render(&mut out, latency, reporter);
        (self.shared.lock().handed - before) as usize
    }

    /// As if the time had passed in which the last of the sound is heard.
    pub fn review_hasten_end(&self) {
        let mut state = self.shared.lock();
        if state.ended_at.is_some() {
            state.ended_at = Some(Instant::now());
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Open an output stream of `T` samples that plays what `shared` holds.
fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: &Arc<Shared>,
    reporter: Reporter,
) -> std::result::Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels);
    let (for_data, for_errors) = (Arc::clone(shared), Arc::clone(shared));
    let mut stereo = Vec::new();
    device.build_output_stream(
        config,
        move |data: &mut [T], info: &OutputCallbackInfo| {
            let stamp = info.timestamp();
            let latency = stamp.playback.duration_since(stamp.callback).as_secs_f64();
            // Buffers have one size in practice, so this allocates once.
            stereo.resize(data.len() / channels * CHANNELS, 0.0);
            for_data.render(&mut stereo, latency, &reporter);
            spread(&stereo, data, channels);
        },
        move |error| for_errors.device_trouble(&error),
        None,
    )
}

/// Write stereo frames to a device buffer whose frames have `channels` samples of type `T`.
fn spread<T>(stereo: &[f32], out: &mut [T], channels: usize)
where
    T: Sample + FromSample<f32>,
{
    // Decoded sound can swing past full scale, and integer formats would wrap around.
    let convert = |sample: f32| T::from_sample(sample.clamp(-1.0, 1.0));
    let pairs = stereo.as_chunks::<CHANNELS>().0;
    for (frame, &[left_in, right_in]) in out.chunks_exact_mut(channels).zip(pairs) {
        match frame {
            [] => {}
            [mono] => *mono = convert((left_in + right_in) / 2.0),
            [left, right, others @ ..] => {
                *left = convert(left_in);
                *right = convert(right_in);
                others.fill(T::EQUILIBRIUM);
            }
        }
    }
}

/// Move samples from the decoder to the queue, until the stream ends or the decode is replaced.
fn read_samples(mut source: impl Read, shared: &Shared, generation: u64) {
    const SAMPLE_BYTES: usize = size_of::<f32>();
    const FRAME_BYTES: usize = CHANNELS * SAMPLE_BYTES;
    let mut bytes = vec![0u8; READ_FRAMES * FRAME_BYTES];
    let mut held = 0; // bytes at the front of `bytes` that are not a whole frame yet
    let mut samples = Vec::with_capacity(READ_FRAMES * CHANNELS);
    loop {
        match source.read(&mut bytes[held..]) {
            Ok(0) => break,
            Ok(count) => held += count,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        let whole = held - held % FRAME_BYTES;
        samples.clear();
        let whole_samples = bytes[..whole].as_chunks::<SAMPLE_BYTES>().0;
        samples.extend(whole_samples.iter().map(|&sample| {
            let value = f32::from_le_bytes(sample);
            // A damaged file can decode to values that are not numbers, and one of those would
            // poison every sum made from the sound.
            if value.is_finite() { value } else { 0.0 }
        }));
        bytes.copy_within(whole..held, 0);
        held -= whole;
        if !samples.is_empty() && !shared.push(generation, &samples) {
            return;
        }
    }
    shared.finish_decoding(generation);
}

/// Take samples at the pace a device would, until told to stop.
fn run_silent(shared: &Shared, reporter: &Reporter, stop: &AtomicBool) {
    let began = Instant::now();
    let mut taken = 0u64;
    let mut scratch = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let due = (began.elapsed().as_secs_f64() * f64::from(shared.rate)) as u64;
        let frames = ((due - taken) as usize).min(SILENT_MAX_FRAMES);
        scratch.resize(frames * CHANNELS, 0.0);
        shared.render(&mut scratch, 0.0, reporter);
        taken = due;
        thread::sleep(SILENT_PERIOD);
    }
}

/// Gain for a volume in percent. The scale is cubic, which makes equal steps sound about
/// equally large.
fn gain_for(percent: u8) -> f32 {
    (f32::from(percent.min(100)) / 100.0).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Clock;
    use std::path::PathBuf;

    /// A low rate keeps the numbers readable: one frame is one millisecond.
    const RATE: u32 = 1000;

    /// A shared state playing `frames` frames of a ramp: frame n is [n, -n].
    fn playing(frames: usize) -> Shared {
        let shared = Shared::new(RATE);
        assert!(shared.push(0, &ramp(0, frames)));
        shared
    }

    fn ramp(from: usize, frames: usize) -> Vec<f32> {
        (from..from + frames)
            .flat_map(|n| [n as f32, -(n as f32)])
            .collect()
    }

    fn render(shared: &Shared, frames: usize, latency: f64, clock: &Clock) -> Vec<f32> {
        let mut out = vec![9.9; frames * CHANNELS];
        shared.render(&mut out, latency, &clock.reporter());
        out
    }

    #[test]
    fn frames_come_out_in_the_order_they_went_in() {
        let (shared, clock) = (playing(100), Clock::new());
        assert_eq!(render(&shared, 50, 0.0, &clock), ramp(0, 50));
        assert_eq!(render(&shared, 50, 0.0, &clock), ramp(50, 50));
        assert_eq!(shared.lock().played(), 100);
    }

    #[test]
    fn nothing_plays_until_enough_is_queued_to_start_cleanly() {
        let (shared, clock) = (playing(10), Clock::new());
        assert_eq!(render(&shared, 5, 0.0, &clock), [0.0; 10]);
        assert_eq!(clock.now(), None);

        assert!(shared.push(0, &ramp(10, 40)));
        assert_eq!(render(&shared, 5, 0.0, &clock), ramp(0, 5));
    }

    #[test]
    fn a_short_file_plays_once_it_is_all_there() {
        let (shared, clock) = (playing(10), Clock::new());
        shared.finish_decoding(0);
        assert_eq!(render(&shared, 5, 0.0, &clock), ramp(0, 5));
    }

    #[test]
    fn the_clock_is_set_to_what_is_being_heard() {
        let (shared, clock) = (playing(200), Clock::new());
        shared.lock().line.origin = 60.0;
        // The first frame of this buffer is heard half a second from now.
        render(&shared, 50, 0.5, &clock);
        let now = clock.now().expect("the first buffer starts the clock");
        assert!((59.5..59.52).contains(&now), "got {now}");
    }

    #[test]
    fn volume_scales_the_sound_but_not_what_is_kept_for_analysis() {
        let (shared, clock) = (playing(100), Clock::new());
        {
            let mut state = shared.lock();
            state.gain = 0.5;
            state.gain_now = 0.5;
        }
        assert_eq!(render(&shared, 2, 0.0, &clock), [0.0, 0.0, 0.5, -0.5]);
        let mut kept = [0.0; 4];
        shared.window(0.002, &mut kept);
        assert_eq!(kept, [0.0, 0.0, 1.0, -1.0]);
    }

    #[test]
    fn a_change_of_volume_is_ramped_across_one_buffer() {
        let shared = Shared::new(RATE);
        assert!(shared.push(0, &[1.0; 200]));
        shared.lock().gain = 0.0;
        let out = render(&shared, 4, 0.0, &Clock::new());
        assert_eq!(out, [0.75, 0.75, 0.5, 0.5, 0.25, 0.25, 0.0, 0.0]);
        assert_eq!(render(&shared, 2, 0.0, &Clock::new()), [0.0; 4]);
    }

    #[test]
    fn a_pause_fades_out_then_holds_its_place() {
        let shared = Shared::new(RATE);
        assert!(shared.push(0, &[1.0; 200]));
        let clock = Clock::new();
        shared.lock().paused = true;
        assert_eq!(render(&shared, 2, 0.0, &clock), [0.5, 0.5, 0.0, 0.0]);
        assert_eq!(render(&shared, 2, 0.0, &clock), [0.0; 4]);
        assert_eq!(render(&shared, 2, 0.0, &clock), [0.0; 4]);
        assert_eq!(shared.lock().played(), 2);

        shared.lock().paused = false;
        assert_eq!(render(&shared, 2, 0.0, &clock), [0.5, 0.5, 1.0, 1.0]);
        assert_eq!(shared.lock().starved, 0, "a pause is not a dry queue");
    }

    #[test]
    fn a_dry_queue_gives_silence_and_then_a_fresh_start_for_the_clock() {
        let (shared, mut clock) = (playing(50), Clock::new());
        render(&shared, 30, 0.0, &clock);
        let out = render(&shared, 30, 0.0, &clock);
        assert_eq!(out[..40], ramp(30, 20));
        assert_eq!(out[40..], [0.0; 20]);
        assert_eq!(shared.lock().starved, 1);
        render(&shared, 30, 0.0, &clock);
        assert_eq!(shared.lock().starved, 1, "one dry spell is counted once");

        // The clock has drifted from the sound meanwhile, by too little to count as a jump.
        clock.start_at(0.09);
        assert!(shared.push(0, &ramp(50, 50)));
        render(&shared, 30, 0.0, &clock);
        let now = clock.now().expect("started");
        assert!((0.05..0.06).contains(&now), "got {now}");
    }

    #[test]
    fn the_end_is_reached_when_the_last_frame_has_been_heard() {
        let (shared, clock) = (playing(20), Clock::new());
        shared.finish_decoding(0);
        render(&shared, 30, 0.03, &clock);
        // 20 ms of sound, heard 30 ms after it was handed over.
        let ended_at = shared.lock().ended_at.expect("the queue ran out for good");
        let wait = ended_at.duration_since(Instant::now()).as_secs_f64();
        assert!((0.04..=0.05).contains(&wait), "ends in {wait} s");
        assert_eq!(shared.lock().starved, 0, "the end is not a dry queue");
    }

    #[test]
    fn a_reader_that_was_replaced_is_turned_away() {
        let shared = playing(10);
        shared.lock().feed.generation = 1;
        assert!(!shared.push(0, &[0.0; 4]));
        shared.finish_decoding(0);
        assert!(!shared.lock().feed.decoded_all);
    }

    #[test]
    fn a_window_holds_the_frames_heard_just_before_a_moment() {
        let (shared, clock) = (playing(100), Clock::new());
        shared.lock().line.origin = 2.0;
        render(&shared, 80, 0.0, &clock);

        let mut out = [9.9; 6];
        shared.window(2.050, &mut out);
        assert_eq!(out, [47.0, -47.0, 48.0, -48.0, 49.0, -49.0]);

        // Frame 79 is the last one played, so a later moment gets the frames up to it.
        shared.window(2.081, &mut out);
        assert_eq!(out, [77.0, -77.0, 78.0, -78.0, 79.0, -79.0]);
        shared.window(99.0, &mut out);
        assert_eq!(out, [77.0, -77.0, 78.0, -78.0, 79.0, -79.0]);

        // Before the start of the file there is nothing.
        shared.window(2.0, &mut out);
        assert_eq!(out, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_window_does_not_reach_past_what_is_kept() {
        let shared = Shared::new(RATE);
        let clock = Clock::new();
        let total = HISTORY_FRAMES + 10;
        let mut fed = 0;
        while fed < total {
            let frames = (total - fed).min(400);
            assert!(shared.push(0, &ramp(fed, frames)));
            render(&shared, frames, 0.0, &clock);
            fed += frames;
        }
        let mut out = [9.9; 4];
        // Frames 9 and 10: the first was overwritten by frame 9 + HISTORY_FRAMES.
        shared.window(0.011, &mut out);
        assert_eq!(out, [0.0, 0.0, 10.0, -10.0]);
    }

    #[test]
    fn a_window_reaches_back_past_the_start_of_a_file_into_the_sound_before_it() {
        let (shared, clock) = (playing(100), Clock::new());
        render(&shared, 60, 0.0, &clock);
        // As if another file had begun with frame 60, at ten seconds of its own time. The
        // count of frames runs on, so what was heard just before it is still to be found.
        shared.lock().line = Timeline {
            origin: 10.0,
            base: 60,
        };
        render(&shared, 20, 0.0, &clock);
        assert_eq!(shared.lock().played(), 20);

        let mut out = [9.9; 6];
        shared.window(10.002, &mut out);
        assert_eq!(out, [59.0, -59.0, 60.0, -60.0, 61.0, -61.0]);
        // The clock goes by the time of the file that is playing.
        let now = clock.now().expect("started");
        assert!((10.0..10.03).contains(&now), "got {now}");
    }

    #[test]
    fn a_stop_starts_the_count_of_frames_again() {
        let (shared, clock) = (playing(100), Clock::new());
        render(&shared, 60, 0.0, &clock);
        let mut audio = audio_around(shared);
        audio.stop();
        {
            let state = audio.shared.lock();
            assert_eq!((state.handed, state.line.base), (0, 0));
        }
        // Nothing of what was playing is left to look back on.
        let mut out = [9.9; 4];
        audio.window(0.06, &mut out);
        assert_eq!(out, [0.0; 4]);
    }

    /// An output around `shared` that takes nothing by itself and decodes nothing: the test
    /// hands out the buffers, and queues the samples.
    fn audio_around(shared: Shared) -> Audio {
        Audio {
            shared: Arc::new(shared),
            decode: None,
            next_decode: None,
            _output: Output::Deaf,
            device: "a test".into(),
            finder: None,
        }
    }

    /// An output that is playing `frames` frames of a ramp from nought, which is all of
    /// the file.
    fn playing_all_of(frames: usize) -> Audio {
        let shared = playing(frames);
        shared.finish_decoding(0);
        audio_around(shared)
    }

    /// Line a file up behind the one that is playing, with `frames` frames of a ramp from
    /// `from` decoded so far. Returns the number of its decode.
    fn line_up(audio: &mut Audio, from: usize, frames: usize) -> u64 {
        audio.play_next(Path::new("next")).expect("lined up");
        let state = audio.shared.lock();
        let generation = state.next.as_ref().expect("lined up").generation;
        drop(state);
        assert!(audio.shared.push(generation, &ramp(from, frames)));
        generation
    }

    #[test]
    fn one_file_goes_into_the_next_in_the_middle_of_a_buffer() {
        let mut audio = playing_all_of(50);
        let next = line_up(&mut audio, 1000, 100);
        let clock = Clock::new();
        assert_eq!(render(&audio.shared, 30, 0.0, &clock), ramp(0, 30));
        let out = render(&audio.shared, 30, 0.0, &clock);
        assert_eq!(out[..40], ramp(30, 20));
        assert_eq!(out[40..], ramp(1000, 10), "nothing lies between the two");

        let state = audio.shared.lock();
        assert_eq!(state.feed.generation, next);
        assert!(state.next.is_none());
        assert_eq!(
            (state.handed, state.line.base, state.played()),
            (60, 50, 10)
        );
        assert_eq!(state.starved, 0, "a join is not a dry queue");
        assert_eq!(state.ended_at, None);
        assert!(
            state.spent.is_some(),
            "the queue of the first file is kept for its owner to clear away"
        );
    }

    #[test]
    fn a_file_that_ends_with_a_buffer_goes_into_the_next_with_the_buffer_after() {
        let mut audio = playing_all_of(30);
        line_up(&mut audio, 1000, 100);
        let clock = Clock::new();
        assert_eq!(render(&audio.shared, 30, 0.0, &clock), ramp(0, 30));
        assert_eq!(audio.shared.lock().leaving, None);
        assert_eq!(render(&audio.shared, 30, 0.0, &clock), ramp(1000, 30));
        assert_eq!(audio.shared.lock().line.base, 30);
    }

    #[test]
    fn a_file_that_is_still_being_decoded_is_not_left_for_the_next() {
        let mut audio = audio_around(playing(50));
        line_up(&mut audio, 1000, 100);
        let clock = Clock::new();
        assert_eq!(render(&audio.shared, 30, 0.0, &clock), ramp(0, 30));
        let out = render(&audio.shared, 30, 0.0, &clock);
        assert_eq!(out[..40], ramp(30, 20));
        assert_eq!(
            out[40..],
            [0.0; 20],
            "the rest of the first file is yet to come"
        );
        assert_eq!(audio.shared.lock().leaving, None);

        assert!(audio.shared.push(0, &ramp(50, 5)));
        audio.shared.finish_decoding(0);
        let out = render(&audio.shared, 30, 0.0, &clock);
        assert_eq!(out[..10], ramp(50, 5));
        assert_eq!(out[10..], ramp(1000, 25));
    }

    #[test]
    fn the_clock_goes_over_when_the_join_is_heard_and_not_when_it_is_handed_over() {
        let mut audio = playing_all_of(50);
        line_up(&mut audio, 1000, 200);
        let mut clock = Clock::new();
        // A frame is heard 40 ms after it is handed over. This buffer holds the join.
        render(&audio.shared, 60, 0.04, &clock);
        assert!(!audio.gone_over(&mut clock));

        // The next buffer begins ten frames into the second file. What is heard meanwhile
        // is frame 20 of the first, and that is the time the clock is given.
        audio.shared.lock().resync = true;
        render(&audio.shared, 10, 0.04, &clock);
        let now = clock.now().expect("started");
        assert!((0.02..0.03).contains(&now), "got {now}");
        assert!(!audio.gone_over(&mut clock));

        // The first file was 50 ms long. Just before that, and just after.
        clock.seek(0.049);
        assert!(!audio.gone_over(&mut clock));
        clock.seek(0.0505);
        assert!(audio.gone_over(&mut clock));
        let now = clock.now().expect("started");
        assert!(
            (0.0004..0.01).contains(&now),
            "the clock reads {now} of the second file"
        );
        assert!(!audio.gone_over(&mut clock), "it says so once");
        assert!(audio.shared.lock().spent.is_none());

        // From here on the device tells the time of the second file.
        audio.shared.lock().resync = true;
        render(&audio.shared, 10, 0.04, &clock);
        let now = clock.now().expect("started");
        assert!((-0.02..-0.01).contains(&now), "got {now}");
    }

    #[test]
    fn a_clock_that_stands_still_is_taken_over_too() {
        let mut audio = playing_all_of(50);
        line_up(&mut audio, 1000, 200);
        let mut clock = Clock::new();
        render(&audio.shared, 60, 0.0, &clock);
        // Paused just after the join was heard, before anyone had asked about it.
        clock.seek(0.052);
        clock.pause();
        assert!(audio.gone_over(&mut clock));
        let now = clock.now().expect("started");
        assert!((0.0019..0.0021).contains(&now), "got {now}");
        clock.resume();
        let now = clock.now().expect("started");
        assert!((0.0019..0.01).contains(&now), "got {now}");
    }

    #[test]
    fn a_look_back_across_a_join_gets_the_end_of_the_file_before() {
        let mut audio = playing_all_of(50);
        line_up(&mut audio, 1000, 100);
        let mut clock = Clock::new();
        render(&audio.shared, 60, 0.0, &clock);

        // The clock still goes by the first file, and its time runs on into the second.
        let mut out = [9.9; 6];
        audio.window(0.052, &mut out);
        assert_eq!(out, [49.0, -49.0, 1000.0, -1000.0, 1001.0, -1001.0]);

        clock.seek(0.055);
        assert!(audio.gone_over(&mut clock));
        // The same frames, by the time of the second file.
        audio.window(0.002, &mut out);
        assert_eq!(out, [49.0, -49.0, 1000.0, -1000.0, 1001.0, -1001.0]);
        // And a moment before the second file began.
        audio.window(-0.010, &mut out);
        assert_eq!(out, [37.0, -37.0, 38.0, -38.0, 39.0, -39.0]);
    }

    #[test]
    fn a_next_file_that_is_not_ready_gives_silence_until_it_is() {
        let mut audio = playing_all_of(20);
        // Ten frames are too few to begin on.
        let next = line_up(&mut audio, 1000, 10);
        let mut clock = Clock::new();
        let out = render(&audio.shared, 30, 0.0, &clock);
        assert_eq!(out[..40], ramp(0, 20));
        assert_eq!(out[40..], [0.0; 20]);
        assert_eq!(render(&audio.shared, 30, 0.0, &clock), [0.0; 60]);
        {
            let state = audio.shared.lock();
            assert_eq!(state.ended_at, None, "the first file is not the last");
            assert_eq!(state.leaving, None, "nothing has gone over yet");
            assert_eq!(
                state.starved, 0,
                "waiting for the next file is not a dry queue"
            );
        }
        assert!(!audio.ended());
        assert!(!audio.gone_over(&mut clock));

        // The clock has run on past the end meanwhile, by too little to count as a jump: only
        // a fresh start puts it right. Then more of the file arrives.
        clock.seek(0.09);
        assert!(audio.shared.push(next, &ramp(1010, 40)));
        assert_eq!(render(&audio.shared, 30, 0.0, &clock), ramp(1000, 30));
        // The clock is put back to where the sound is: at the end of the first file, which
        // is where the second begins.
        let now = clock.now().expect("started");
        assert!((0.02..0.03).contains(&now), "got {now}");
        assert!(audio.gone_over(&mut clock));
        let now = clock.now().expect("started");
        assert!((-0.001..0.01).contains(&now), "got {now}");
        assert_eq!(audio.shared.lock().starved, 0);
    }

    #[test]
    fn a_next_file_with_no_sound_in_it_leaves_the_file_before_to_end_as_the_last() {
        let mut audio = playing_all_of(20);
        audio.play_next(Path::new("next")).expect("lined up");
        let next = audio
            .shared
            .lock()
            .next
            .as_ref()
            .expect("lined up")
            .generation;
        let mut clock = Clock::new();
        render(&audio.shared, 30, 0.0, &clock);
        assert_eq!(
            audio.shared.lock().ended_at,
            None,
            "its decoder may yet deliver"
        );

        audio.shared.finish_decoding(next);
        render(&audio.shared, 30, 0.0, &clock);
        assert!(audio.ended());
        assert!(!audio.gone_over(&mut clock));
        assert_eq!(audio.failure(), None, "the file that played had sound");
    }

    #[test]
    fn a_next_file_shorter_than_a_buffer_is_played_whole() {
        let mut audio = playing_all_of(20);
        let next = line_up(&mut audio, 1000, 5);
        audio.shared.finish_decoding(next);
        let mut clock = Clock::new();
        let out = render(&audio.shared, 30, 0.0, &clock);
        assert_eq!(out[..40], ramp(0, 20));
        assert_eq!(out[40..50], ramp(1000, 5));
        assert_eq!(out[50..], [0.0; 10]);

        // It is over 25 ms from now. The clock stands still meanwhile, so nothing but the end
        // of the file can take it over.
        clock.pause();
        assert!(!audio.ended());
        assert!(!audio.gone_over(&mut clock));
        wait_for("the end of the short file", || {
            let ended_at = audio.shared.lock().ended_at;
            ended_at.is_some_and(|at| Instant::now() >= at)
        });
        // Now it is over. That is not said of it before the clock has gone over to it:
        // whoever asks would take the end for that of the file before, and start this one
        // a second time.
        assert!(!audio.ended());
        assert!(audio.gone_over(&mut clock));
        assert!(audio.ended());
        assert_eq!(audio.failure(), None);
    }

    #[test]
    fn a_file_that_comes_short_right_after_a_join_has_not_run_dry() {
        let mut audio = playing_all_of(50);
        // Enough of the next file to begin on, and no more yet.
        let next = line_up(&mut audio, 1000, 45);
        let clock = Clock::new();
        assert_eq!(render(&audio.shared, 30, 0.0, &clock), ramp(0, 30));
        // This buffer wants more than the last of the one file and all there is of the other.
        let out = render(&audio.shared, 100, 0.0, &clock);
        assert_eq!(out[..40], ramp(30, 20));
        assert_eq!(out[40..130], ramp(1000, 45));
        assert_eq!(out[130..], [0.0; 70]);
        assert_eq!(
            audio.shared.lock().starved,
            0,
            "a file that has only just begun has not run dry"
        );

        // Further into that file, it has.
        assert!(audio.shared.push(next, &ramp(1045, 30)));
        assert_eq!(render(&audio.shared, 20, 0.0, &clock), ramp(1045, 20));
        let out = render(&audio.shared, 20, 0.0, &clock);
        assert_eq!(out[..20], ramp(1065, 10));
        assert_eq!(audio.shared.lock().starved, 1);
    }

    #[test]
    fn a_file_lined_up_late_still_follows_the_one_that_ran_out() {
        let mut audio = playing_all_of(20);
        let mut clock = Clock::new();
        // The device is handed the last of the file 50 ms before that is heard.
        render(&audio.shared, 30, 0.05, &clock);
        assert!(audio.shared.lock().ended_at.is_some());
        assert!(!audio.ended(), "its last frames are still to be heard");

        line_up(&mut audio, 1000, 100);
        assert_eq!(audio.shared.lock().ended_at, None);
        let out = render(&audio.shared, 30, 0.05, &clock);
        assert_eq!(out, ramp(1000, 30));
        clock.seek(0.03);
        assert!(audio.gone_over(&mut clock));
        assert!(!audio.ended());
    }

    #[test]
    fn a_pause_can_fall_on_a_join() {
        let mut audio = playing_all_of(20);
        line_up(&mut audio, 1000, 100);
        let clock = Clock::new();
        audio.set_paused(true);
        // The buffer that fades out takes the last of one file and the first of the next.
        let out = render(&audio.shared, 30, 0.0, &clock);
        // Frame 1 of the first file at 28 parts in 30, and the last frame at next to nothing.
        assert!((out[2] - 28.0 / 30.0).abs() < 1e-3, "got {}", out[2]);
        assert!(out[58].abs() < 1e-2, "the fade ends on {}", out[58]);
        assert_eq!(render(&audio.shared, 30, 0.0, &clock), [0.0; 60]);
        {
            let state = audio.shared.lock();
            assert_eq!((state.handed, state.line.base), (30, 20));
            assert_eq!(state.ended_at, None);
        }
        audio.set_paused(false);
        assert_eq!(
            render(&audio.shared, 2, 0.0, &clock),
            [505.0, -505.0, 1011.0, -1011.0]
        );
        assert_eq!(audio.shared.lock().starved, 0);
    }

    #[test]
    fn one_file_lined_up_takes_the_place_of_another() {
        let mut audio = playing_all_of(20);
        let first = line_up(&mut audio, 1000, 100);
        line_up(&mut audio, 2000, 100);
        assert!(
            !audio.shared.push(first, &ramp(0, 1)),
            "the decoder of the first has been replaced"
        );
        let out = render(&audio.shared, 30, 0.0, &Clock::new());
        assert_eq!(out[40..], ramp(2000, 10));
    }

    #[test]
    fn dropping_the_next_file_wakes_a_reader_that_waits_for_room() {
        let mut audio = audio_around(playing(100));
        assert!(
            audio.drop_next(),
            "there is nothing to drop, and no harm in it"
        );
        // Half a second of sound is all the queue takes.
        let next = line_up(&mut audio, 1000, 500);
        let shared = Arc::clone(&audio.shared);
        let reader = thread::spawn(move || shared.push(next, &ramp(1500, 10)));
        thread::sleep(Duration::from_millis(50));
        assert!(
            !reader.is_finished(),
            "nothing takes from that queue before the join"
        );

        assert!(audio.drop_next());
        wait_for("the reader to give up", || reader.is_finished());
        assert!(!reader.join().expect("the reader ended"));
        assert!(audio.shared.lock().next.is_none());
        // The file that is playing is none the worse for it.
        assert_eq!(render(&audio.shared, 10, 0.0, &Clock::new()), ramp(0, 10));
    }

    #[test]
    fn it_is_too_late_to_drop_a_file_once_the_device_has_the_first_of_it() {
        let mut audio = playing_all_of(20);
        line_up(&mut audio, 1000, 100);
        let mut clock = Clock::new();
        render(&audio.shared, 30, 0.0, &clock);
        assert!(!audio.drop_next());
        assert!(
            audio.play_next(Path::new("another")).is_err(),
            "nothing is lined up while the clock has not gone over"
        );
        assert_eq!(render(&audio.shared, 10, 0.0, &clock), ramp(1010, 10));

        clock.seek(0.03);
        assert!(audio.gone_over(&mut clock));
        assert!(audio.drop_next());
        line_up(&mut audio, 2000, 100);
        assert!(audio.drop_next());
        assert_eq!(render(&audio.shared, 10, 0.0, &clock), ramp(1020, 10));
    }

    #[test]
    fn a_stop_lets_go_of_the_file_that_was_lined_up_too() {
        // Before the join, and after it.
        for joined in [false, true] {
            let mut audio = playing_all_of(20);
            let next = line_up(&mut audio, 1000, 100);
            let clock = Clock::new();
            if joined {
                render(&audio.shared, 30, 0.0, &clock);
                assert!(audio.shared.lock().leaving.is_some());
            }
            audio.stop();
            assert!(!audio.shared.push(next, &ramp(0, 1)));
            assert!(!audio.shared.push(0, &ramp(0, 1)));
            {
                let state = audio.shared.lock();
                assert!(state.next.is_none() && state.spent.is_none());
                assert_eq!((state.leaving, state.handed), (None, 0));
            }
            assert_eq!(render(&audio.shared, 5, 0.0, &clock), [0.0; 10]);
            assert!(audio.drop_next());
        }
    }

    #[test]
    fn a_device_error_is_a_failure_only_once_the_device_stops_asking_for_sound() {
        let (shared, clock) = (playing(100), Clock::new());
        let error = cpal::Error::with_message(ErrorKind::BackendError, "I/O error");
        shared.device_trouble(&error);
        let audio = audio_around(shared);
        assert_eq!(audio.failure(), None, "the device may yet play");

        audio.shared.lock().last_asked = Instant::now() - 2 * DEVICE_STALL;
        let failure = audio.failure().expect("the device has gone quiet");
        assert_eq!(failure, Failure::Device("I/O error".into()));
        assert_eq!(failure.to_string(), "the sound device failed (I/O error)");

        render(&audio.shared, 10, 0.0, &clock);
        assert_eq!(audio.failure(), None, "it plays after all");
    }

    #[test]
    fn a_device_that_ran_dry_has_not_failed() {
        let shared = playing(100);
        shared.device_trouble(&cpal::Error::new(ErrorKind::Xrun));
        shared.lock().last_asked = Instant::now() - 2 * DEVICE_STALL;
        let audio = audio_around(shared);
        assert_eq!(audio.failure(), None);
        assert!(
            audio.summary().ends_with("ran dry once"),
            "{}",
            audio.summary()
        );
    }

    /// Hands out a few bytes at a time, as a pipe may.
    struct Trickle<'a>(&'a [u8]);

    impl Read for Trickle<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let count = self.0.len().min(buffer.len()).min(5);
            buffer[..count].copy_from_slice(&self.0[..count]);
            self.0 = &self.0[count..];
            Ok(count)
        }
    }

    #[test]
    fn samples_are_read_whole_however_the_bytes_arrive() {
        let sent = [
            0.25f32,
            -0.25,
            0.5,
            -0.5,
            f32::NAN,
            f32::INFINITY,
            1.0,
            -1.0,
        ];
        let mut bytes: Vec<u8> = sent
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        bytes.extend([1, 2, 3]); // a frame cut short by the end of the stream

        let shared = Shared::new(RATE);
        read_samples(Trickle(&bytes), &shared, 0);
        let state = shared.lock();
        let queued: Vec<f32> = state.feed.queue.iter().copied().collect();
        assert_eq!(queued, [0.25, -0.25, 0.5, -0.5, 0.0, 0.0, 1.0, -1.0]);
        assert!(state.feed.decoded_all);
    }

    #[test]
    fn stereo_is_fitted_to_the_channels_of_the_device() {
        let stereo = [0.5, -0.25, 1.5, -1.5];

        let mut mono = [9.9f32; 2];
        spread(&stereo, &mut mono, 1);
        assert_eq!(mono, [0.125, 0.0]);

        let mut surround = [9.9f32; 8];
        spread(&stereo, &mut surround, 4);
        assert_eq!(surround, [0.5, -0.25, 0.0, 0.0, 1.0, -1.0, 0.0, 0.0]);

        let mut integers = [0i16; 4];
        spread(&stereo, &mut integers, 2);
        assert_eq!(integers, [16384, -8192, i16::MAX, i16::MIN]);
    }

    #[test]
    fn volume_runs_from_silence_to_full() {
        assert_eq!(gain_for(0), 0.0);
        assert_eq!(gain_for(100), 1.0);
        assert_eq!(gain_for(50), 0.125);
        assert_eq!(gain_for(200), 1.0);
    }

    /// Frame `n` of a 440 Hz tone at half scale, in 16 bits.
    fn tone_at(n: u32) -> i16 {
        let phase = f64::from(n) * 440.0 * std::f64::consts::TAU / f64::from(SILENT_RATE);
        (phase.sin() * 0.5 * 32767.0) as i16
    }

    /// A 440 Hz tone at half scale, as a 16-bit stereo WAV file.
    fn tone_file(name: &str, milliseconds: u32) -> PathBuf {
        tone_piece(name, 0..SILENT_RATE / 1000 * milliseconds)
    }

    /// The frames `frames` of that tone, as a 16-bit stereo WAV file. Pieces that follow
    /// one another are one tone when they are played one after the other.
    fn tone_piece(name: &str, frames: std::ops::Range<u32>) -> PathBuf {
        let rate = SILENT_RATE;
        let samples: Vec<u8> = frames
            .flat_map(|n| {
                let value = tone_at(n);
                [value.to_le_bytes(), value.to_le_bytes()].concat()
            })
            .collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + samples.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(2u16.to_le_bytes()); // channels
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 4).to_le_bytes()); // bytes per second
        wav.extend(4u16.to_le_bytes()); // bytes per frame
        wav.extend(16u16.to_le_bytes()); // bits per sample
        wav.extend(b"data");
        wav.extend((samples.len() as u32).to_le_bytes());
        wav.extend(samples);
        let path = std::env::temp_dir().join(format!("edm-{}-{name}.wav", std::process::id()));
        std::fs::write(&path, wav).expect("the temporary directory is writable");
        path
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// A way to find things that are no files for the sound engine: what is at a place
    /// that begins with `far:` has to be found, and is found as `found` says. Before it
    /// answers, the finder waits for word to go on, if it is given a way to hear it. It
    /// notes whether it was still wanted when it looked.
    fn finder_of(
        found: impl Fn(&Path) -> std::result::Result<Input, String> + Send + Sync + 'static,
        go: Option<std::sync::mpsc::Receiver<()>>,
        wanted_then: Arc<Mutex<Vec<bool>>>,
    ) -> Finder {
        let found = Arc::new(found);
        let go = Arc::new(Mutex::new(go));
        Arc::new(move |path: &Path| {
            if !path.starts_with("far:") {
                return None;
            }
            let (found, go, path) = (Arc::clone(&found), Arc::clone(&go), path.to_path_buf());
            let wanted_then = Arc::clone(&wanted_then);
            let find = move |wanted: &dyn Fn() -> bool| {
                if let Some(go) = go.lock().unwrap().as_ref() {
                    go.recv().expect("word to go on");
                }
                wanted_then.lock().unwrap().push(wanted());
                found(&path)
            };
            Some(Box::new(find) as Find)
        })
    }

    #[test]
    fn what_has_to_be_found_first_plays_once_it_is_found() {
        let tone = tone_file("found", 250);
        let (go, may_go) = std::sync::mpsc::channel();
        let wanted = Arc::new(Mutex::new(Vec::new()));
        let clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        let there = tone.clone();
        audio.find_with(finder_of(
            move |_| Ok(Input::file(&there)),
            Some(may_go),
            Arc::clone(&wanted),
        ));
        // A file is played as ever, and is never being found.
        audio.play(&tone, 0.0).expect("ffmpeg starts");
        assert!(!audio.finding());
        wait_for("the file to end", || audio.ended());

        let asked = Instant::now();
        audio
            .play(Path::new("far:/track"), 0.0)
            .expect("nothing to fail yet");
        assert!(
            asked.elapsed() < Duration::from_millis(500),
            "it waited to be found"
        );
        // While it is being found, nothing has gone wrong and nothing is over.
        thread::sleep(Duration::from_millis(150));
        assert!(audio.finding());
        assert!(!audio.begun() && !audio.ended() && !audio.decoded_all());
        assert_eq!(audio.failure(), None);

        go.send(()).unwrap();
        wait_for("the sound to begin", || audio.begun());
        assert!(!audio.finding());
        wait_for("the middle of it", || clock.now() >= Some(0.2));
        let mut heard = [0.0f32; 2 * 4800];
        audio.window(0.2, &mut heard);
        let power = heard.iter().map(|sample| sample * sample).sum::<f32>() / heard.len() as f32;
        assert!((0.34..0.36).contains(&power.sqrt()), "{}", power.sqrt());
        wait_for("the end of it", || audio.ended());
        assert_eq!(audio.failure(), None);
        assert_eq!(*wanted.lock().unwrap(), [true]);
        std::fs::remove_file(&tone).expect("the file is still there");
    }

    #[test]
    fn more_is_kept_queued_of_what_had_to_be_found_than_of_a_file() {
        // Twelve seconds of tone: more than is ever queued of anything.
        let tone = tone_file("deep", 12_000);
        let clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        let there = tone.clone();
        audio.find_with(finder_of(
            move |_| Ok(Input::file(&there)),
            None,
            Arc::default(),
        ));
        // Held, so that nothing is taken out again, and the queue fills as far as it goes.
        audio.set_paused(true);
        let queued = |audio: &Audio| audio.shared.lock().feed.queue.len() / CHANNELS;
        let settled = |audio: &Audio| {
            let before = queued(audio);
            thread::sleep(Duration::from_millis(150));
            before > 0 && queued(audio) == before
        };
        let rate = f64::from(SILENT_RATE);

        audio.play(&tone, 0.0).expect("ffmpeg starts");
        wait_for("the queue of a file to fill", || settled(&audio));
        let of_a_file = queued(&audio) as f64 / rate;
        assert!(
            (QUEUE_SECONDS..QUEUE_SECONDS + 0.2).contains(&of_a_file),
            "{of_a_file} s"
        );

        audio
            .play(Path::new("far:/stream"), 0.0)
            .expect("nothing to fail yet");
        wait_for("the queue of a stream to fill", || settled(&audio));
        let of_a_stream = queued(&audio) as f64 / rate;
        assert!(
            (STREAM_QUEUE_SECONDS..STREAM_QUEUE_SECONDS + 0.2).contains(&of_a_stream),
            "{of_a_stream} s"
        );
        // A file after it is a file again.
        audio.play(&tone, 0.0).expect("ffmpeg starts");
        wait_for("the queue of a file to fill", || settled(&audio));
        assert!(queued(&audio) as f64 / rate < QUEUE_SECONDS + 0.2);

        // And the stream that is lined up behind a file has the room of a stream.
        audio
            .play_next(Path::new("far:/stream"))
            .expect("nothing to fail yet");
        let next = |audio: &Audio| {
            let state = audio.shared.lock();
            state
                .next
                .as_ref()
                .map_or(0, |next| next.queue.len() / CHANNELS)
        };
        wait_for("the queue of the next to fill", || {
            let before = next(&audio);
            thread::sleep(Duration::from_millis(150));
            before > 0 && next(&audio) == before
        });
        assert!(next(&audio) as f64 / rate >= STREAM_QUEUE_SECONDS);
        std::fs::remove_file(&tone).expect("the file is still there");
    }

    #[test]
    fn what_cannot_be_found_fails_and_says_why() {
        let wanted = Arc::new(Mutex::new(Vec::new()));
        let mut audio = Audio::open_silent(Clock::new().reporter());
        audio.find_with(finder_of(
            |_| Err("this video is unavailable".into()),
            None,
            Arc::clone(&wanted),
        ));
        audio
            .play(Path::new("far:/gone"), 0.0)
            .expect("nothing to fail yet");
        wait_for("word that it was not found", || audio.failure().is_some());
        assert_eq!(
            audio.failure(),
            Some(Failure::NotFound("this video is unavailable".into()))
        );
        assert_eq!(
            audio.failure().unwrap().to_string(),
            "this video is unavailable"
        );
        assert!(!audio.finding() && !audio.begun());
        // What is played next starts clean.
        let tone = tone_file("after-gone", 100);
        audio.play(&tone, 0.0).expect("ffmpeg starts");
        assert_eq!(audio.failure(), None);
        wait_for("the file to end", || audio.ended());
        assert_eq!(audio.failure(), None);
        std::fs::remove_file(&tone).expect("the file is still there");
    }

    #[test]
    fn what_falls_over_while_it_looks_has_not_found_it_and_says_so() {
        let mut audio = Audio::open_silent(Clock::new().reporter());
        let fall = |_: &Path| -> std::result::Result<Input, String> {
            panic!("this one falls over, which a test of it is to see")
        };
        audio.find_with(finder_of(fall, None, Arc::default()));
        audio
            .play(Path::new("far:/fell"), 0.0)
            .expect("nothing to fail yet");
        wait_for("word that it was not found", || audio.failure().is_some());
        assert_eq!(audio.failure(), Some(Failure::NotFound(FELL_OVER.into())));
        assert!(!audio.finding());
        // The output is as good as it was.
        let tone = tone_file("after-a-fall", 100);
        audio.play(&tone, 0.0).expect("ffmpeg starts");
        wait_for("the file to end", || audio.ended());
        assert_eq!(audio.failure(), None);
        std::fs::remove_file(&tone).expect("the file is still there");
    }

    #[test]
    fn what_is_found_and_cannot_be_decoded_fails_as_a_file_would() {
        let mut audio = Audio::open_silent(Clock::new().reporter());
        let nothing = std::env::temp_dir().join(format!("edm-{}-nothing", std::process::id()));
        audio.find_with(finder_of(
            move |_| Ok(Input::file(&nothing)),
            None,
            Arc::default(),
        ));
        audio
            .play(Path::new("far:/nothing-there"), 0.0)
            .expect("nothing to fail yet");
        wait_for("word that there is no sound", || audio.failure().is_some());
        assert_eq!(audio.failure(), Some(Failure::NoSound));
        assert!(!audio.finding());
    }

    #[test]
    fn letting_go_of_what_is_still_being_found_waits_for_nothing() {
        let tone = tone_file("let-go", 100);
        let (go, may_go) = std::sync::mpsc::channel();
        let wanted = Arc::new(Mutex::new(Vec::new()));
        let mut audio = Audio::open_silent(Clock::new().reporter());
        audio.find_with(finder_of(
            |_| Err("found too late to matter".into()),
            Some(may_go),
            Arc::clone(&wanted),
        ));
        // Three in a row, each in place of the one before, and then a file: none of
        // them is waited for, though none has been found.
        let asked = Instant::now();
        for track in ["far:/one", "far:/two", "far:/three"] {
            audio
                .play(Path::new(track), 0.0)
                .expect("nothing to fail yet");
            assert!(audio.finding());
        }
        audio.play(&tone, 0.0).expect("ffmpeg starts");
        assert!(
            asked.elapsed() < Duration::from_secs(2),
            "one of them was waited for"
        );
        assert!(!audio.finding());
        // They are found now, too late: each sees that nobody waits, and what it found
        // is not held against the file that plays.
        for _ in 0..3 {
            go.send(()).unwrap();
        }
        wait_for("the finders to look", || wanted.lock().unwrap().len() == 3);
        assert_eq!(*wanted.lock().unwrap(), [false, false, false]);
        wait_for("the file to end", || audio.ended());
        assert_eq!(audio.failure(), None);
        // And an output that is dropped with something still being found does not wait.
        audio
            .play(Path::new("far:/four"), 0.0)
            .expect("nothing to fail yet");
        let dropped = Instant::now();
        drop(audio);
        assert!(dropped.elapsed() < Duration::from_secs(2));
        std::fs::remove_file(&tone).expect("the file is still there");
    }

    #[test]
    fn what_has_to_be_found_can_be_lined_up_and_follows_with_nothing_between() {
        let (first, second) = (tone_file("near", 250), tone_file("far", 250));
        let mut clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        let there = second.clone();
        audio.find_with(finder_of(
            move |_| Ok(Input::file(&there)),
            None,
            Arc::default(),
        ));
        audio.play(&first, 0.0).expect("ffmpeg starts");
        audio
            .play_next(Path::new("far:/second"))
            .expect("nothing to fail yet");
        wait_for("the sound to go over", || audio.gone_over(&mut clock));
        // What was heard across the join is the one tone: a hole would pull the level down.
        wait_for("some of the second", || clock.now() >= Some(0.1));
        let mut heard = [0.0f32; 2 * 4800];
        audio.window(0.05, &mut heard);
        let power = heard.iter().map(|sample| sample * sample).sum::<f32>() / heard.len() as f32;
        assert!((0.34..0.36).contains(&power.sqrt()), "{}", power.sqrt());
        wait_for("the end of the second", || audio.ended());
        assert_eq!(audio.failure(), None);
        for file in [first, second] {
            std::fs::remove_file(&file).expect("the file is still there");
        }
    }

    #[test]
    fn a_file_lined_up_that_is_not_found_leaves_the_one_before_to_end_as_the_last() {
        let first = tone_file("last-after-all", 200);
        let mut clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        audio.find_with(finder_of(
            |_| Err("it is gone".into()),
            None,
            Arc::default(),
        ));
        audio.play(&first, 0.0).expect("ffmpeg starts");
        audio
            .play_next(Path::new("far:/gone"))
            .expect("nothing to fail yet");
        wait_for("the first to end", || audio.ended());
        assert!(!audio.gone_over(&mut clock));
        // The file that played has nothing held against it.
        assert_eq!(audio.failure(), None);
        std::fs::remove_file(&first).expect("the file is still there");
    }

    #[test]
    fn a_file_plays_to_its_end_at_the_pace_of_a_device() {
        let path = tone_file("whole", 250);
        let clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        let asked = Instant::now();
        audio.play(&path, 0.0).expect("ffmpeg starts");

        wait_for("the clock to start", || clock.now().is_some());
        wait_for("the middle of the file", || clock.now() >= Some(0.2));
        let mut heard = [0.0f32; 2 * 4800];
        audio.window(0.2, &mut heard);
        wait_for("the end of the file", || audio.ended());
        let took = asked.elapsed().as_secs_f64();
        std::fs::remove_file(&path).expect("the file is still there");

        assert_eq!(audio.failure(), None);
        // The device gives the sound its pace: a quarter second of it is not over at once.
        // How long it takes at most on a busy machine is nothing this can put a number
        // to, and the least is not a quarter second sharp either: the thread that stands
        // in for a device takes sound for the time since it last looked, which is longer
        // when it was held up.
        assert!(took >= 0.2, "a quarter second took {took} s");
        let power = heard.iter().map(|sample| sample * sample).sum::<f32>() / heard.len() as f32;
        let level = power.sqrt();
        assert!(
            (0.34..0.36).contains(&level),
            "a half-scale sine has a level near 0.354, got {level}"
        );
        assert_eq!(heard[0], heard[1], "both channels carry the tone");
    }

    #[test]
    fn a_file_goes_into_the_next_at_the_pace_of_a_device() {
        // A quarter second of this tone is a whole number of its swings, so two of these
        // files joined are one tone that runs through.
        let (first, second) = (tone_file("first", 250), tone_file("second", 250));
        let mut clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        let asked = Instant::now();
        audio.play(&first, 0.0).expect("ffmpeg starts");
        audio.play_next(&second).expect("ffmpeg starts again");

        wait_for("the clock to start", || clock.now().is_some());
        // How far the clock is put back when it is taken over: by the length of the first
        // file. It is read just before and just after, so this holds however busy the
        // machine is, which the time of day it happens at does not.
        let mut back = 0.0;
        wait_for("the sound to go over", || {
            let before = clock.now().expect("started");
            let gone = audio.gone_over(&mut clock);
            back = before - clock.now().expect("started");
            gone
        });
        let went_over = asked.elapsed().as_secs_f64();
        wait_for("the end of the second file", || audio.ended());
        let took = asked.elapsed().as_secs_f64();
        for path in [&first, &second] {
            std::fs::remove_file(path).expect("the file is still there");
        }

        assert_eq!(audio.failure(), None);
        assert!(
            (0.24..0.2501).contains(&back),
            "the clock was put back by {back} s"
        );
        // The device gives the sound its pace, as in the test above, give or take what
        // it takes in one go after it was held up.
        assert!(
            went_over >= 0.2,
            "the first quarter second took {went_over} s"
        );
        assert!(took >= 0.45, "half a second took {took} s");
        {
            let state = audio.shared.lock();
            assert_eq!(
                state.handed, 24_000,
                "every frame of both files and no more"
            );
            assert_eq!(state.line.base, 12_000);
            assert_eq!(state.starved, 0);
        }

        // A tenth of a second of what was heard, with the join in the middle of it.
        let mut heard = [0.0f32; 2 * 4800];
        audio.window(0.05, &mut heard);
        let left: Vec<f32> = heard.iter().step_by(2).copied().collect();
        let power = left.iter().map(|sample| sample * sample).sum::<f32>() / left.len() as f32;
        let level = power.sqrt();
        assert!(
            (0.34..0.36).contains(&level),
            "a half-scale sine has a level near 0.354, got {level}"
        );
        // From one sample to the next such a tone moves by 0.029 at most. A frame lost or
        // doubled at the join would show as a bigger step. Silence between the files would
        // not: what is kept holds the frames of the files and nothing else. That is what
        // the tests with a device of their own are for, further down.
        let step = left
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(step < 0.03, "the tone jumps by {step} somewhere");
    }

    /// An output that decodes files for real and takes nothing by itself: the test hands
    /// out the buffers.
    fn output_without_a_device() -> Audio {
        Audio {
            shared: Arc::new(Shared::new(SILENT_RATE)),
            decode: None,
            next_decode: None,
            _output: Output::Silent {
                stop: Arc::default(),
                thread: None,
            },
            device: "a test".into(),
            finder: None,
        }
    }

    /// Play `files` one into the next through an output without a device, the way a player
    /// does: each is lined up once the sound has gone over to the one before it. Returns
    /// every frame a device would have been given, up to the last one of the last file,
    /// and the counts of frames at which the second file and those after it began.
    ///
    /// A device asks at the pace of the sound, and the decoders are far ahead of it. Here
    /// nothing sets a pace, so each buffer waits for the decoders instead. Whatever silence
    /// there is in what comes back was put there by the output, and not by a decoder that
    /// was asked too soon.
    fn play_in_a_row(files: &[&Path]) -> (Vec<f32>, Vec<usize>) {
        const BUFFER: usize = 480;
        let mut audio = output_without_a_device();
        let mut clock = Clock::new();
        let mut files = files.iter();
        audio
            .play(files.next().expect("a file to play"), 0.0)
            .expect("ffmpeg starts");
        if let Some(second) = files.next() {
            audio.play_next(second).expect("ffmpeg starts again");
        }

        let enough = (BUFFER * CHANNELS).max(audio.shared.samples_in(PREFILL_SECONDS));
        let (mut heard, mut joins) = (Vec::new(), Vec::new());
        loop {
            wait_for("the decoders", || {
                let state = audio.shared.lock();
                let has = |feed: &Feed| feed.decoded_all || feed.queue.len() >= enough;
                state.ended_at.is_some()
                    || if state.feed.decoded_all {
                        state.next.as_ref().is_none_or(has)
                    } else {
                        has(&state.feed)
                    }
            });
            if audio.shared.lock().ended_at.is_some() {
                break;
            }
            let mut out = vec![9.9; BUFFER * CHANNELS];
            audio.shared.render(&mut out, 0.0, &clock.reporter());
            heard.extend(out);

            // The part of the owner: follow the sound over, and line up the file after.
            if audio.shared.lock().leaving.is_some() {
                clock.seek(1e6);
                assert!(audio.gone_over(&mut clock));
                // The decoder that is kept is that of the file now playing. Left in the
                // place of the next one, it would be let go of with the next file lined up.
                assert!(audio.decode.is_some() && audio.next_decode.is_none());
                joins.push(audio.shared.lock().line.base as usize);
                if let Some(next) = files.next() {
                    audio.play_next(next).expect("ffmpeg starts again");
                }
            }
        }
        heard.truncate(audio.shared.lock().handed as usize * CHANNELS);
        (heard, joins)
    }

    /// Whether `heard` is the test tone from its first frame on, every sample of it.
    fn assert_is_the_tone(heard: &[f32], what: &str) {
        for (n, frame) in heard.as_chunks::<CHANNELS>().0.iter().enumerate() {
            let tone = f32::from(tone_at(n as u32)) / 32768.0;
            assert_eq!(*frame, [tone; CHANNELS], "{what}: frame {n}");
        }
    }

    /// Two seconds of the tone, cut in two at a frame where it is in mid-swing: a frame
    /// lost or doubled there shows as a step.
    const TONE_FRAMES: u32 = 2 * SILENT_RATE;
    const TONE_CUT: u32 = 48_017;

    #[test]
    fn two_files_cut_from_one_tone_join_to_the_sample() {
        let first = tone_piece("cut-1", 0..TONE_CUT);
        let second = tone_piece("cut-2", TONE_CUT..TONE_FRAMES);
        let (heard, joins) = play_in_a_row(&[&first, &second]);
        for path in [&first, &second] {
            std::fs::remove_file(path).expect("the file is still there");
        }

        assert_eq!(joins, [TONE_CUT as usize]);
        assert_eq!(heard.len(), TONE_FRAMES as usize * CHANNELS);
        assert_is_the_tone(&heard, "two files");
    }

    #[test]
    fn three_files_in_a_row_each_keep_their_decoder_to_the_end() {
        // The one in the middle is longer than the queue holds, so its decoder is still at
        // work when the sound has gone over to it and the third file is lined up. Letting
        // go of the wrong decoder then would cut the middle file short.
        let cuts = [0, 12_011, 84_023, TONE_FRAMES];
        let pieces: Vec<PathBuf> = cuts
            .windows(2)
            .map(|cut| tone_piece(&format!("row-{}", cut[0]), cut[0]..cut[1]))
            .collect();
        let files: Vec<&Path> = pieces.iter().map(PathBuf::as_path).collect();
        let (heard, joins) = play_in_a_row(&files);
        for path in &pieces {
            std::fs::remove_file(path).expect("the file is still there");
        }

        assert_eq!(joins, [12_011, 84_023]);
        assert_eq!(heard.len(), TONE_FRAMES as usize * CHANNELS);
        assert_is_the_tone(&heard, "three files");
    }

    /// What `ffmpeg` makes of the WAV file at `wav` with these arguments, in a file of
    /// its own with this extension. `None` if this `ffmpeg` cannot make that kind of file.
    fn encoded(wav: &Path, extension: &str, arguments: &[&str]) -> Option<PathBuf> {
        let out = wav.with_extension(extension);
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-y", "-i"])
            .arg(wav)
            .args(arguments)
            .arg(&out)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .ok()?;
        status.success().then_some(out)
    }

    /// What is left at a join by each kind of file, with the real decoders and no sound.
    /// This needs an `ffmpeg` that can make the files, takes a few seconds, and prints
    /// what it finds:
    ///
    /// `cargo test --release what_each_kind_of_file_leaves -- --ignored --nocapture`
    ///
    /// The tone is cut in two, each half is made into a file of its own, and the two are
    /// played one into the other. Files that keep every sample must come back as the one
    /// tone, to the sample. The others are encoded each for itself, so what they hold at
    /// their ends is not the tone exactly, and some hold silence there that the decoder
    /// does not take off. That is told, and not held against the player.
    #[test]
    #[ignore]
    fn what_each_kind_of_file_leaves_at_a_join() {
        let kinds: [(&str, &[&str], bool); 6] = [
            ("wav", &[], true),
            ("flac", &[], true),
            ("mp3", &["-c:a", "libmp3lame", "-b:a", "192k"], false),
            ("ogg", &["-c:a", "libvorbis", "-q:a", "6"], false),
            ("opus", &["-c:a", "libopus", "-b:a", "128k"], false),
            ("m4a", &["-c:a", "aac", "-b:a", "192k"], false),
        ];
        let first = tone_piece("kinds-1", 0..TONE_CUT);
        let second = tone_piece("kinds-2", TONE_CUT..TONE_FRAMES);
        let (cut, total) = (TONE_CUT as usize, TONE_FRAMES as usize);
        let mut made = Vec::new();

        for (kind, arguments, exact) in kinds {
            let pieces = if kind == "wav" {
                Some((first.clone(), second.clone()))
            } else {
                encoded(&first, kind, arguments).zip(encoded(&second, kind, arguments))
            };
            let Some((one, two)) = pieces else {
                assert!(!exact, "this ffmpeg cannot make {kind} files");
                println!("{kind:5} this ffmpeg cannot make such files");
                continue;
            };
            made.extend([one.clone(), two.clone()]);
            let (heard, joins) = play_in_a_row(&[&one, &two]);
            let joined_at = joins.first().copied().unwrap_or(0);
            let left: Vec<f32> = heard.iter().step_by(CHANNELS).copied().collect();

            // The longest silence within a twentieth of a second of the join, and the
            // biggest step there: what is left of x[n+1] - 2 cos(w) x[n] + x[n-1], which is
            // nothing for a tone that runs on.
            let near = joined_at.saturating_sub(2400)..(joined_at + 2400).min(left.len());
            let (mut silent, mut run) = (0, 0);
            for sample in &left[near.clone()] {
                run = if sample.abs() < 0.005 { run + 1 } else { 0 };
                silent = silent.max(run);
            }
            let k = 2.0 * (440.0 * std::f32::consts::TAU / SILENT_RATE as f32).cos();
            let step = left[near]
                .windows(3)
                .map(|x| (x[2] - k * x[1] + x[0]).abs())
                .fold(0.0f32, f32::max);
            let power = left.iter().map(|x| x * x).sum::<f32>() / left.len().max(1) as f32;

            println!(
                "{kind:5} {} frames ({:+}), the second file from frame {joined_at} ({:+}), \
                 {:.1} ms of silence at the join, a step of {:.1}% of full scale",
                left.len(),
                left.len() as i64 - total as i64,
                joined_at as i64 - cut as i64,
                silent as f64 * 1e3 / f64::from(SILENT_RATE),
                step * 100.0,
            );
            let level = power.sqrt();
            assert!((0.3..0.4).contains(&level), "{kind}: a level of {level}");
            assert!(
                left.len().abs_diff(total) < 4800,
                "{kind}: {} frames",
                left.len()
            );
            assert!(
                joined_at.abs_diff(cut) < 4800,
                "{kind}: joined at {joined_at}"
            );
            if exact {
                assert_eq!((left.len(), joined_at), (total, cut), "{kind}");
                assert_is_the_tone(&heard, kind);
            }
        }
        for path in made {
            std::fs::remove_file(&path).expect("the file is still there");
        }
    }

    #[test]
    fn a_file_can_be_started_in_the_middle_and_replaced() {
        let path = tone_file("middle", 250);
        let clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        audio.play(&path, 0.0).expect("ffmpeg starts");
        wait_for("the clock to start", || clock.now().is_some());

        audio.play(&path, 0.15).expect("ffmpeg starts again");
        wait_for("the end of the file", || audio.ended());
        std::fs::remove_file(&path).expect("the file is still there");

        // The clock was set to the middle of the file and has run to about its end, a
        // quarter second in. Not to it exactly: the clock follows what the device says
        // by degrees, and on a busy machine it is a few hundredths behind. Past the end
        // it runs on, so how far past it reads says only how long this took to look.
        let now = clock.now().expect("started");
        assert!(now >= 0.2, "the clock reads {now} at the end");
        let played = audio.shared.lock().played();
        assert!(
            (4750..4850).contains(&played),
            "0.1 s was left, {played} frames played"
        );
    }

    #[test]
    fn a_file_that_cannot_be_decoded_is_a_failure_not_a_hang() {
        let clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        audio
            .play(Path::new("/nonexistent/edm-test.wav"), 0.0)
            .expect("ffmpeg starts");
        wait_for("the failure to show", || audio.failure().is_some());
        assert_eq!(audio.failure(), Some(Failure::NoSound));
        assert_eq!(clock.now(), None);
    }

    #[test]
    fn dropping_a_paused_player_does_not_hang() {
        // Longer than the queue, so that the reader ends up waiting for room in it.
        let path = tone_file("paused", 1500);
        let mut audio = Audio::open_silent(Clock::new().reporter());
        audio.set_paused(true);
        audio.play(&path, 0.0).expect("ffmpeg starts");
        thread::sleep(Duration::from_millis(100));
        drop(audio);
        std::fs::remove_file(&path).expect("the file is still there");
    }
}

/// Review harness: the engine against a model of it, driven by one thread with made-up
/// files, every step picked at random.
///
/// The harness is the test code of the review of the work that closed the gap between
/// files. Its tests are the ones whose names begin with `review_`, here and beside the
/// player. Three of them take long and are left out of a plain `cargo test`. All four run
/// with `cargo test review_ -- --include-ignored`, in half a minute.
#[cfg(test)]
mod review_model {
    use super::*;
    use crate::clock::Clock;

    const RATE: u32 = 1000;

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    struct File {
        id: u32,
        generation: u64,
        len: usize,
        fed: usize,
        done: bool,
        queue: VecDeque<[f32; 2]>,
    }

    struct Model {
        cur: File,
        next: Option<File>,
        log: Vec<[f32; 2]>,
        line: Timeline,
        leaving: Option<Timeline>,
        ids: u32,
        joins: usize,
        late_joins: usize,
        ends: usize,
    }

    fn length(rng: &mut Rng) -> usize {
        match rng.below(10) {
            0 => 0,
            1..=3 => 1 + rng.below(10),
            4..=7 => 11 + rng.below(200),
            _ => 200 + rng.below(1800),
        }
    }

    fn new_file(m_ids: &mut u32, generation: u64, rng: &mut Rng) -> File {
        *m_ids += 1;
        File {
            id: *m_ids,
            generation,
            len: length(rng),
            fed: 0,
            done: false,
            queue: VecDeque::new(),
        }
    }

    fn play(audio: &mut Audio, rng: &mut Rng, ids: &mut u32) -> (File, Timeline) {
        let start = if rng.below(3) == 0 { 12.5 } else { 0.0 };
        audio.stop();
        let generation = {
            let mut state = audio.shared.lock();
            state.line.origin = start;
            state.gain_now = if start > 0.0 { 0.0 } else { state.gain };
            state.feed.generation
        };
        (
            new_file(ids, generation, rng),
            Timeline {
                origin: start,
                base: 0,
            },
        )
    }

    fn feed(audio: &Audio, file: &mut File, rng: &mut Rng, full: usize) {
        if file.done || file.fed >= file.len || file.queue.len() >= full {
            return;
        }
        let count = (1 + rng.below(64)).min(file.len - file.fed);
        let frames: Vec<[f32; 2]> = (file.fed..file.fed + count)
            .map(|n| [file.id as f32, n as f32])
            .collect();
        let samples: Vec<f32> = frames.iter().flatten().copied().collect();
        assert!(audio.shared.push(file.generation, &samples));
        file.queue.extend(frames);
        file.fed += count;
    }

    fn finish(audio: &Audio, file: &mut File, rng: &mut Rng) {
        if file.done {
            return;
        }
        if file.fed == file.len || rng.below(8) == 0 {
            audio.shared.finish_decoding(file.generation);
            file.done = true;
        }
    }

    fn check(audio: &Audio, m: &Model, step: usize) {
        let state = audio.shared.lock();
        let what = format!("step {step}");
        assert_eq!(state.next.is_some(), m.next.is_some(), "{what}");
        assert_eq!(state.leaving, m.leaving, "{what}");
        assert_eq!(state.spent.is_some(), m.leaving.is_some(), "{what}");
        assert_eq!(state.line, m.line, "{what}");
        assert!(state.handed >= state.line.base, "{what}");
        assert_eq!(state.handed as usize, m.log.len(), "{what}");
        assert_eq!(state.feed.generation, m.cur.generation, "{what}");
        assert_eq!(state.feed.queue.len(), m.cur.queue.len() * 2, "{what}");
        assert_eq!(state.feed.decoded_all, m.cur.done, "{what}");
        if let (Some(next), Some(model)) = (&state.next, &m.next) {
            assert_eq!(next.generation, model.generation, "{what}");
            assert_eq!(next.queue.len(), model.queue.len() * 2, "{what}");
            assert_eq!(next.decoded_all, model.done, "{what}");
        }
        let nothing_to_come = m.cur.done
            && m.cur.queue.is_empty()
            && m.next
                .as_ref()
                .is_none_or(|next| next.done && next.queue.is_empty());
        if state.ended_at.is_some() {
            assert!(nothing_to_come, "{what}: said to end with sound to come");
        }
        let played = state.handed - state.line.base;
        drop(state);
        let no_sound = m.cur.done && played == 0 && m.cur.queue.is_empty();
        assert_eq!(
            audio.failure() == Some(Failure::NoSound),
            no_sound,
            "{what}"
        );
        if audio.ended() {
            assert!(nothing_to_come && m.leaving.is_none(), "{what}");
        }
    }

    fn run(seed: u64, steps: usize) -> (usize, usize, usize) {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut audio = Audio {
            shared: Arc::new(Shared::new(RATE)),
            decode: None,
            next_decode: None,
            _output: Output::Deaf,
            device: "a model".into(),
            finder: None,
        };
        let prefill = audio.shared.samples_in(PREFILL_SECONDS) / CHANNELS;
        let full = audio.shared.samples_in(QUEUE_SECONDS) / CHANNELS;
        let mut clock = Clock::new();
        let mut ids = 0;
        let (cur, line) = play(&mut audio, &mut rng, &mut ids);
        let mut m = Model {
            cur,
            next: None,
            log: Vec::new(),
            line,
            leaving: None,
            ids,
            joins: 0,
            late_joins: 0,
            ends: 0,
        };
        for step in 0..steps {
            let what = format!("seed {seed} step {step}");
            match rng.below(100) {
                0..=24 => feed(&audio, &mut m.cur, &mut rng, full),
                25..=29 => finish(&audio, &mut m.cur, &mut rng),
                30..=44 => {
                    if let Some(next) = &mut m.next {
                        feed(&audio, next, &mut rng, full);
                    }
                }
                45..=49 => {
                    if let Some(next) = &mut m.next {
                        finish(&audio, next, &mut rng);
                    }
                }
                50..=79 => {
                    let wanted = rng.below(65);
                    let latency = [0.0, 0.01, 0.04][rng.below(3)];
                    let (paused, gain, gain_now, before, starved, ended_before) = {
                        let state = audio.shared.lock();
                        (
                            state.paused,
                            state.gain,
                            state.gain_now,
                            state.handed,
                            state.starved,
                            state.ended_at.is_some(),
                        )
                    };
                    let fresh = Clock::new();
                    let mut out = vec![9.9f32; wanted * CHANNELS];
                    audio.shared.render(&mut out, latency, &fresh.reporter());

                    let holding = paused && gain_now == 0.0;
                    let played = before - m.line.base;
                    let primed = played > 0 || m.cur.done || m.cur.queue.len() >= prefill;
                    let here = if holding || !primed {
                        0
                    } else {
                        wanted.min(m.cur.queue.len())
                    };
                    let mut expected: Vec<[f32; 2]> = m.cur.queue.drain(..here).collect();
                    let ready = m.next.as_ref().is_some_and(|next| {
                        next.queue.len() >= prefill || (next.done && !next.queue.is_empty())
                    });
                    let mut joined = false;
                    if !holding && here < wanted && m.cur.done && ready {
                        let mut next = m.next.take().expect("ready");
                        let there = (wanted - here).min(next.queue.len());
                        expected.extend(next.queue.drain(..there));
                        m.leaving.get_or_insert(m.line);
                        m.line = Timeline {
                            origin: 0.0,
                            base: before + here as u64,
                        };
                        m.cur = next;
                        joined = true;
                        m.joins += 1;
                        if here == 0 {
                            m.late_joins += 1;
                        }
                    }
                    let take = expected.len();
                    m.log.extend(expected.iter().copied());

                    let state = audio.shared.lock();
                    assert_eq!(state.handed, before + take as u64, "{what}");
                    for (index, frame) in expected.iter().enumerate() {
                        let kept = state.history[(before as usize + index) % HISTORY_FRAMES];
                        assert_eq!(kept, *frame, "{what}: frame {index} of the buffer");
                    }
                    assert!(
                        out[take * CHANNELS..].iter().all(|&sample| sample == 0.0),
                        "{what}"
                    );
                    if !paused && gain == gain_now && gain == 1.0 {
                        let flat: Vec<f32> = expected.iter().flatten().copied().collect();
                        assert_eq!(out[..take * CHANNELS], flat[..], "{what}");
                    }
                    // What the clock was told: the time of the first frame of the buffer,
                    // on the timeline of the file whose end is still to be heard.
                    if take > 0 {
                        let by = m.leaving.unwrap_or(m.line);
                        let told = by.time_of(before, RATE) - latency;
                        let now = fresh.now().expect("told");
                        assert!(
                            (told - 1e-9..told + 0.02).contains(&now),
                            "{what}: {now} for {told}"
                        );
                    } else {
                        assert_eq!(fresh.now(), None, "{what}");
                    }
                    // Running dry.
                    let grew = state.starved - starved;
                    let short = !paused && take < wanted;
                    let mid_file = !m.cur.done && before > m.line.base;
                    if grew > 0 {
                        assert!(grew == 1 && short && mid_file && !joined, "{what}");
                    }
                    if short && mid_file && take > 0 {
                        assert_eq!(grew, 1, "{what}");
                    }
                    // The end.
                    let nothing_to_come = m.cur.done
                        && m.cur.queue.is_empty()
                        && m.next
                            .as_ref()
                            .is_none_or(|next| next.done && next.queue.is_empty());
                    if short && nothing_to_come {
                        assert!(state.ended_at.is_some(), "{what}: no end");
                        if !ended_before {
                            m.ends += 1;
                        }
                    }
                }
                80..=82 => {
                    let paused = audio.shared.lock().paused;
                    audio.set_paused(!paused);
                }
                83..=88 => {
                    let lined = audio.play_next(Path::new("next"));
                    if m.leaving.is_some() {
                        assert!(lined.is_err(), "{what}");
                    } else {
                        lined.expect("lined up");
                        let state = audio.shared.lock();
                        assert_eq!(state.ended_at, None, "{what}");
                        let generation = state.next.as_ref().expect("lined up").generation;
                        drop(state);
                        m.next = Some(new_file(&mut m.ids, generation, &mut rng));
                    }
                }
                89..=90 => {
                    let dropped = audio.drop_next();
                    assert_eq!(dropped, m.leaving.is_none(), "{what}");
                    if dropped {
                        m.next = None;
                    }
                }
                91..=96 => match m.leaving {
                    None => assert!(!audio.gone_over(&mut clock), "{what}"),
                    Some(leaving) => {
                        let joined_at = leaving.time_of(m.line.base, RATE);
                        let by = [-0.5, -0.05, 0.002, 0.5][rng.below(4)];
                        let over = |audio: &Audio| {
                            let at = audio.shared.lock().ended_at;
                            at.is_some_and(|at| Instant::now() >= at)
                        };
                        let over_before = over(&audio);
                        if rng.below(4) == 0 {
                            clock.pause();
                        }
                        clock.seek(joined_at + by);
                        let went = audio.gone_over(&mut clock);
                        let over_after = over(&audio);
                        if by > 0.0 || over_before {
                            assert!(went, "{what}");
                        } else if !over_after {
                            assert!(!went, "{what}");
                        }
                        if went {
                            m.leaving = None;
                            let now = clock.now().expect("started");
                            assert!(
                                (by - 1e-9..by + 0.02).contains(&now),
                                "{what}: {now} for {by}"
                            );
                            assert!(!audio.gone_over(&mut clock), "{what}: said twice");
                        }
                        clock.resume();
                    }
                },
                97 => {
                    let (cur, line) = play(&mut audio, &mut rng, &mut m.ids);
                    m.cur = cur;
                    m.next = None;
                    m.log.clear();
                    m.line = line;
                    m.leaving = None;
                }
                98 => audio.set_volume([0, 50, 100][rng.below(3)]),
                _ => {
                    if !m.log.is_empty() {
                        let kept = m.log.len().saturating_sub(HISTORY_FRAMES);
                        let count = kept + rng.below(m.log.len() - kept);
                        let by = m.leaving.unwrap_or(m.line);
                        let mut out = [9.9f32; 2];
                        audio.window(by.time_of(count as u64 + 1, RATE), &mut out);
                        assert_eq!(out, m.log[count], "{what}: frame {count}");
                    }
                }
            }
            check(&audio, &m, step);
        }
        (m.joins, m.late_joins, m.ends)
    }

    /// 300 runs of 4000 steps each, which take four seconds.
    #[test]
    #[ignore]
    fn review_the_engine_does_what_a_model_of_it_does() {
        let mut totals = (0, 0, 0);
        for seed in 1..=300 {
            let (joins, late, ends) = run(seed, 4000);
            totals = (totals.0 + joins, totals.1 + late, totals.2 + ends);
        }
        println!(
            "{} joins, {} of them after the file before had run out, {} ends",
            totals.0, totals.1, totals.2
        );
        assert!(totals.0 > 1000 && totals.2 > 100);
    }
}

/// Review harness: the engine with real decoders and real threads. One thread stands in
/// for the device, and the test's own thread does what the owner of the sound does,
/// picked at random. No sound device is opened.
#[cfg(test)]
mod review_threads {
    use super::*;
    use crate::clock::Clock;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    const LENGTHS: [usize; 9] = [0, 0, 7, 300, 2000, 12_000, 30_000, 100_000, 48_017];

    /// A WAV file whose frame `n` tells both `n` and which file it is.
    fn numbered(dir: &Path, id: usize) -> PathBuf {
        let samples: Vec<u8> = (0..LENGTHS[id])
            .flat_map(|n| {
                let left = (n % 30_000) as i16 - 15_000;
                let right = ((n / 30_000) * 64 + id) as i16;
                [left.to_le_bytes(), right.to_le_bytes()].concat()
            })
            .collect();
        let rate = SILENT_RATE;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + samples.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((samples.len() as u32).to_le_bytes());
        wav.extend(samples);
        let path = dir.join(format!("{id}.wav"));
        std::fs::write(&path, wav).expect("written");
        path
    }

    fn told(frame: [f32; 2]) -> (usize, usize) {
        let left = (frame[0] * 32768.0).round() as i64 + 15_000;
        let right = (frame[1] * 32768.0).round() as i64;
        (
            (right % 64) as usize,
            ((right / 64) * 30_000 + left) as usize,
        )
    }

    fn decoders_left() -> usize {
        let me = std::process::id().to_string();
        let mut left = 0;
        for entry in std::fs::read_dir("/proc").expect("proc").flatten() {
            let stat = std::fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
            // pid (comm) state ppid ...
            let Some((_, rest)) = stat.rsplit_once(") ") else {
                continue;
            };
            let parent = rest.split(' ').nth(1).unwrap_or("");
            // A child that has ended and not been waited for counts too.
            if parent == me && stat.contains("(ffmpeg)") {
                left += 1;
            }
        }
        left
    }

    fn stress(seed: u64, ops: usize, dir: &Path) -> String {
        let files: Vec<PathBuf> = (0..LENGTHS.len()).map(|id| numbered(dir, id)).collect();
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut clock = Clock::new();
        let mut audio = Audio {
            shared: Arc::new(Shared::new(SILENT_RATE)),
            decode: None,
            next_decode: None,
            _output: Output::Silent {
                stop: Arc::default(),
                thread: None,
            },
            device: "a test".into(),
            finder: None,
        };
        // Odd while the owner is in the middle of something.
        let seq = Arc::new(AtomicU64::new(0));
        // Counts the times the sound was cut off and started afresh.
        let cut = Arc::new(AtomicU64::new(0));
        let progress = Arc::new(AtomicU64::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let wrong: Arc<Mutex<Option<String>>> = Arc::default();
        let seen = Arc::new(Mutex::new((0u64, 0u64, 0u64))); // frames checked, joins, buffers

        let device = {
            let (shared, reporter) = (Arc::clone(&audio.shared), clock.reporter());
            let (seq, cut, done) = (Arc::clone(&seq), Arc::clone(&cut), Arc::clone(&done));
            let (wrong, seen) = (Arc::clone(&wrong), Arc::clone(&seen));
            let mut rng = Rng(seed.wrapping_mul(77) | 1);
            thread::spawn(move || {
                let mut expect: Option<(usize, usize)> = None;
                let mut last_cut = 0;
                let mut out = Vec::new();
                while !done.load(Ordering::SeqCst) {
                    let wanted = match rng.below(4) {
                        0 => 1 + rng.below(64),
                        1 => 480,
                        2 => 1024,
                        _ => 4096,
                    };
                    let latency = [0.0, 0.01, 0.03][rng.below(3)];
                    out.clear();
                    out.resize(wanted * CHANNELS, 9.9);
                    let seq_before = seq.load(Ordering::SeqCst);
                    let cut_before = cut.load(Ordering::SeqCst);
                    let before = shared.lock().handed;
                    shared.render(&mut out, latency, &reporter);
                    let frames: Vec<[f32; 2]> = {
                        let state = shared.lock();
                        (before..state.handed.max(before))
                            .map(|count| state.history[count as usize % HISTORY_FRAMES])
                            .collect()
                    };
                    let clean = seq_before % 2 == 0 && seq.load(Ordering::SeqCst) == seq_before;
                    if !clean {
                        expect = None;
                    } else {
                        if cut_before != last_cut {
                            expect = None;
                            last_cut = cut_before;
                        }
                        let mut seen = seen.lock().unwrap();
                        seen.2 += 1;
                        for frame in frames {
                            let (id, n) = told(frame);
                            let fault = match expect {
                                None => None,
                                Some((was, at)) if was == id && at == n => None,
                                Some((was, at)) if at == LENGTHS[was] && n == 0 => {
                                    seen.1 += 1;
                                    None
                                }
                                Some((was, at)) => Some(format!(
                                    "seed {seed}: frame {n} of file {id} came where frame {at} \
                                     of file {was} was due"
                                )),
                            };
                            if let Some(fault) = fault {
                                wrong.lock().unwrap().get_or_insert(fault);
                            }
                            if id == 0 || id >= LENGTHS.len() || n >= LENGTHS[id] {
                                wrong.lock().unwrap().get_or_insert(format!(
                                    "seed {seed}: no such frame: {frame:?}"
                                ));
                            }
                            expect = Some((id, n + 1));
                            seen.0 += 1;
                        }
                    }
                    match rng.below(8) {
                        0 => thread::sleep(Duration::from_millis(3)),
                        1 => thread::yield_now(),
                        _ => thread::sleep(Duration::from_millis(1)),
                    }
                }
            })
        };
        let watchdog = {
            let (progress, done) = (Arc::clone(&progress), Arc::clone(&done));
            thread::spawn(move || {
                let (mut last, mut since) = (0, Instant::now());
                while !done.load(Ordering::SeqCst) {
                    let now = progress.load(Ordering::SeqCst);
                    if now != last {
                        (last, since) = (now, Instant::now());
                    } else if since.elapsed() > Duration::from_secs(20) {
                        eprintln!("seed {seed}: the owner of the sound hangs after {now} steps");
                        std::process::abort();
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            })
        };

        let (mut lined, mut refused, mut went) = (0, 0, 0);
        let mut slowest = Duration::ZERO;
        // Do one thing as the owner of the sound, between the marks that tell the device
        // thread that it is being done.
        macro_rules! owner {
            ($cuts:expr, $what:expr) => {{
                let began = Instant::now();
                seq.fetch_add(1, Ordering::SeqCst);
                if $cuts {
                    cut.fetch_add(1, Ordering::SeqCst);
                }
                let came = $what;
                seq.fetch_add(1, Ordering::SeqCst);
                slowest = slowest.max(began.elapsed());
                progress.fetch_add(1, Ordering::SeqCst);
                came
            }};
        }
        for _ in 0..ops {
            let pick = |rng: &mut Rng| files[1 + rng.below(files.len() - 1)].clone();
            let first = pick(&mut rng);
            owner!(true, {
                audio.play(&first, 0.0).expect("ffmpeg starts");
                clock.seek(0.0);
            });
            thread::sleep(Duration::from_millis(rng.below(60) as u64));
            let second = pick(&mut rng);
            if owner!(false, audio.play_next(&second)).is_ok() {
                lined += 1;
            }
            for _ in 0..5 + rng.below(40) {
                thread::sleep(Duration::from_millis(rng.below(10) as u64));
                match rng.below(100) {
                    0..=69 => {
                        if owner!(false, audio.gone_over(&mut clock)) {
                            went += 1;
                            {
                                let state = audio.shared.lock();
                                assert!(state.leaving.is_none() && state.spent.is_none());
                            }
                            if rng.below(5) > 0 {
                                let another = pick(&mut rng);
                                owner!(false, audio.play_next(&another)).expect("gone over");
                                lined += 1;
                            }
                        }
                    }
                    70..=74 => {
                        let leaving = audio.shared.lock().leaving.is_some();
                        let dropped = owner!(false, audio.drop_next());
                        // Only the owner ends the time in which it is too late.
                        assert!(!(leaving && dropped), "seed {seed}");
                        if dropped {
                            assert!(audio.shared.lock().next.is_none(), "seed {seed}");
                        }
                    }
                    75..=82 => {
                        let another = pick(&mut rng);
                        match owner!(false, audio.play_next(&another)) {
                            Ok(()) => lined += 1,
                            Err(_) => {
                                refused += 1;
                                assert!(audio.shared.lock().leaving.is_some(), "seed {seed}");
                            }
                        }
                    }
                    83..=90 => {
                        owner!(false, {
                            audio.set_paused(true);
                            clock.pause();
                        });
                        thread::sleep(Duration::from_millis(rng.below(6) as u64));
                        owner!(false, {
                            audio.set_paused(false);
                            clock.resume();
                        });
                    }
                    91..=92 => {
                        owner!(true, audio.stop());
                        assert!(!audio.begun() && !audio.ended(), "seed {seed}");
                    }
                    _ => {}
                }
            }
        }
        // Whatever is going on, letting go of it all must come back.
        drop(audio);
        progress.fetch_add(1, Ordering::SeqCst);
        done.store(true, Ordering::SeqCst);
        device.join().expect("the device thread ended");
        watchdog.join().expect("the watchdog ended");
        if let Some(fault) = wrong.lock().unwrap().take() {
            panic!("{fault}");
        }
        assert_eq!(decoders_left(), 0, "seed {seed}: decoders left behind");
        let seen = seen.lock().unwrap();
        format!(
            "seed {seed}: {lined} lined up, {refused} refused, went over {went} times, {} joins \
             seen in {} frames of {} buffers, slowest step {slowest:?}",
            seen.1, seen.0, seen.2
        )
    }

    /// Three runs of some nine seconds each. `REVIEW_SEEDS` sets how many there are and
    /// `REVIEW_FIRST` which is the first.
    #[test]
    #[ignore]
    fn review_the_engine_holds_up_with_real_decoders_and_threads() {
        let dir = std::env::temp_dir().join(format!("edm-review-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("made");
        let seeds: u64 = std::env::var("REVIEW_SEEDS")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(3);
        let first: u64 = std::env::var("REVIEW_FIRST")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(1);
        for seed in first..first + seeds {
            println!("{}", stress(seed, 60, &dir));
        }
        std::fs::remove_dir_all(&dir).expect("removed");
    }
}

#[cfg(test)]
mod review_seek {
    use super::*;
    use crate::clock::Clock;

    /// Review harness: what a start beyond the end of a file comes to in the engine.
    #[test]
    fn review_a_start_past_the_end_of_a_file_is_taken_for_a_file_with_no_sound() {
        // A quarter second of sound, as a 16-bit stereo WAV file.
        let frames = SILENT_RATE / 4;
        let samples: Vec<u8> = (0..frames)
            .flat_map(|n| [(n % 200) as u8, 1, 0, 2])
            .collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + samples.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(SILENT_RATE.to_le_bytes());
        wav.extend((SILENT_RATE * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((samples.len() as u32).to_le_bytes());
        wav.extend(samples);
        let path = std::env::temp_dir().join(format!("edm-review-seek-{}.wav", std::process::id()));
        std::fs::write(&path, wav).expect("written");

        let clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        audio.play(&path, 5.0).expect("ffmpeg starts");
        let deadline = Instant::now() + Duration::from_secs(10);
        while audio.failure().is_none() && !audio.ended() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let (failure, ended) = (audio.failure(), audio.ended());
        std::fs::remove_file(&path).expect("removed");
        println!("failure: {failure:?}, ended: {ended}");
        assert_eq!(failure, Some(Failure::NoSound));
    }
}
