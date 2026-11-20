//! Sound, decoded and played inside this process.
//!
//! An `ffmpeg` child decodes a file to raw samples. A reader thread moves them into a queue,
//! and the sound device takes them out again as fast as it plays them. How many it has taken
//! is the position of the sound: that steers the media clock, so pictures follow what is
//! heard. The last second or so of played sound is kept, so that effects can react to it.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, OutputCallbackInfo, Sample, SampleFormat, SizedSample};

use crate::clock::Reporter;
use crate::media::PcmPipe;
use crate::{NAME, Result};

/// Samples per frame. Sound is stereo all the way from the decoder to the device callback.
pub const CHANNELS: usize = 2;

/// How much sound the reader keeps queued ahead of the device, in seconds. The decoder runs far
/// faster than playback, so this only has to cover a hiccup in reading.
const QUEUE_SECONDS: f64 = 0.5;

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

struct State {
    /// Interleaved stereo samples waiting for the device.
    queue: VecDeque<f32>,
    /// Counts decodes. A reader that finds a later number than its own has been replaced.
    generation: u64,
    /// The decoder has delivered everything in the file.
    decoded_all: bool,
    /// Frames handed to the device since the sound was last stopped. The sound kept for
    /// analysis is laid down by this count, and not by how far into a file a frame is: that
    /// starts again with every file, and the sound that is kept must not.
    handed: u64,
    /// Where the file that is playing stands against that count.
    line: Timeline,
    paused: bool,
    /// The gain asked for, and the gain the last buffer ended on. A buffer ramps from the
    /// second to the first.
    gain: f32,
    gain_now: f32,
    /// The next position reported does not continue from the one before.
    resync: bool,
    /// When the last frame of the file will have been heard.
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
}

impl State {
    /// Frames of the file that is playing handed to the device so far.
    fn played(&self) -> u64 {
        self.handed - self.line.base
    }
}

/// What the reader thread, the device thread and the owner of an [`Audio`] have in common.
struct Shared {
    state: Mutex<State>,
    /// Signalled when the queue has room again, and when its reader has been replaced.
    room: Condvar,
    rate: u32,
}

impl Shared {
    fn new(rate: u32) -> Self {
        let state = State {
            queue: VecDeque::new(),
            generation: 0,
            decoded_all: false,
            handed: 0,
            line: Timeline {
                origin: 0.0,
                base: 0,
            },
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
        let mut guard = self.lock();
        let state = &mut *guard;
        state.last_asked = Instant::now();

        // A pause lets one more buffer through while the gain ramps down to zero: a waveform
        // cut off in mid-swing is heard as a click.
        let target = if state.paused { 0.0 } else { state.gain };
        let holding = state.paused && state.gain_now == 0.0;
        let primed = state.played() > 0
            || state.decoded_all
            || state.queue.len() >= self.samples_in(PREFILL_SECONDS);
        let take = if holding || !primed {
            0
        } else {
            wanted.min(state.queue.len() / CHANNELS)
        };

        let first = state.handed;
        let step = (target - state.gain_now) / take.max(1) as f32;
        let mut gain = state.gain_now;
        let frames = out.as_chunks_mut::<CHANNELS>().0;
        for (index, frame) in frames.iter_mut().take(take).enumerate() {
            let left = state.queue.pop_front().unwrap_or_default();
            let right = state.queue.pop_front().unwrap_or_default();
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

        let position = (take > 0).then(|| {
            let media_time = state.line.time_of(first, self.rate) - latency;
            (media_time, std::mem::take(&mut state.resync))
        });
        if take < wanted && !state.paused {
            if state.decoded_all {
                let tail = Duration::from_secs_f64(latency + self.seconds(take as u64));
                state.ended_at.get_or_insert(Instant::now() + tail);
            } else {
                // The queue ran dry. The clock runs on without the sound meanwhile, so the
                // next position is a fresh start for it.
                if !state.resync && first > state.line.base {
                    state.starved += 1;
                }
                state.resync = true;
            }
        }
        drop(guard);

        self.room.notify_one();
        match position {
            Some((media_time, true)) => reporter.restart(media_time),
            Some((media_time, false)) => reporter.report(media_time),
            None => {}
        }
    }

    /// Queue decoded samples, waiting while the queue is full. Returns `false` once another
    /// decode has replaced this one, and its samples are no longer wanted.
    fn push(&self, generation: u64, samples: &[f32]) -> bool {
        let mut state = self.lock();
        while state.generation == generation && state.queue.len() >= self.samples_in(QUEUE_SECONDS)
        {
            state = self
                .room
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.generation != generation {
            return false;
        }
        state.queue.extend(samples);
        true
    }

    fn finish_decoding(&self, generation: u64) {
        let mut state = self.lock();
        if state.generation == generation {
            state.decoded_all = true;
        }
    }

    /// Copy the frames that end at `media_time` into `out`, interleaved stereo: the sound heard
    /// just before that moment. A moment the device has not been given sound for yet is taken
    /// as the latest one it has. Frames that are not kept come out as silence.
    fn window(&self, media_time: f64, out: &mut [f32]) {
        let state = self.lock();
        let frames = (out.len() / CHANNELS) as i64;
        let handed = state.handed as i64;
        let end = state.line.count_at(media_time, self.rate).min(handed);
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
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device(error) => write!(f, "the sound device failed ({error})"),
            Self::NoSound => f.write_str("ffmpeg found no sound to decode"),
        }
    }
}

/// A decode in progress: the `ffmpeg` process and the thread reading from it.
struct Decode {
    pipe: PcmPipe,
    reader: Option<JoinHandle<()>>,
}

impl Drop for Decode {
    fn drop(&mut self) {
        // The reader is either reading, which ends when the decoder dies, or waiting for room
        // in the queue, which `Audio::stop` has ended by replacing its generation.
        self.pipe.stop();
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
    _output: Output,
    device: String,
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
            _output: Output::Device { _stream: stream },
            device: name,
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
            _output: Output::Silent {
                stop,
                thread: Some(thread),
            },
            device: "no device".into(),
        }
    }

    /// An output for tests of what goes on around the sound: which file is played next, and
    /// when. Nothing takes its samples and `play` decodes nothing, so no file has to be
    /// there and no `ffmpeg` either.
    #[cfg(test)]
    pub fn open_deaf() -> Self {
        Self {
            shared: Arc::new(Shared::new(SILENT_RATE)),
            decode: None,
            _output: Output::Deaf,
            device: "no device".into(),
        }
    }

    /// Start playing the sound of `path` from `start` seconds, in place of whatever was playing.
    pub fn play(&mut self, path: &Path, start: f64) -> Result<()> {
        self.stop();
        #[cfg(test)]
        if matches!(self._output, Output::Deaf) {
            return Ok(());
        }
        let mut pipe = PcmPipe::spawn(path, start, self.shared.rate)?;
        let samples = pipe.take_samples().expect("a new pipe has its samples");
        let generation = {
            let mut state = self.shared.lock();
            state.line.origin = start;
            // Sound that starts in mid-file is faded in, for the same reason a pause fades out.
            state.gain_now = if start > 0.0 { 0.0 } else { state.gain };
            state.generation
        };
        let shared = Arc::clone(&self.shared);
        let reader = thread::spawn(move || read_samples(samples, &shared, generation));
        self.decode = Some(Decode {
            pipe,
            reader: Some(reader),
        });
        Ok(())
    }

    /// Stop the current decode, if there is one, and forget what it queued. The output goes
    /// on, playing silence, until something else is played.
    pub fn stop(&mut self) {
        {
            let mut state = self.shared.lock();
            state.generation += 1;
            state.queue.clear();
            state.decoded_all = false;
            state.handed = 0;
            state.line.base = 0;
            state.resync = true;
            state.ended_at = None;
            state.history.fill([0.0; CHANNELS]);
        }
        self.shared.room.notify_all();
        self.decode = None;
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

    /// Whether the file has been played to its end.
    pub fn ended(&self) -> bool {
        let ended_at = self.shared.lock().ended_at;
        ended_at.is_some_and(|at| Instant::now() >= at)
    }

    /// Why there is no sound, if something has gone wrong.
    pub fn failure(&self) -> Option<Failure> {
        let state = self.shared.lock();
        if let Some(error) = &state.device_error
            && state.last_asked.elapsed() > DEVICE_STALL
        {
            return Some(Failure::Device(error.clone()));
        }
        (state.decoded_all && state.played() == 0 && state.queue.is_empty())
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
        shared.lock().generation = 1;
        assert!(!shared.push(0, &[0.0; 4]));
        shared.finish_decoding(0);
        assert!(!shared.lock().decoded_all);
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

    fn audio_around(shared: Shared) -> Audio {
        Audio {
            shared: Arc::new(shared),
            decode: None,
            _output: Output::Silent {
                stop: Arc::default(),
                thread: None,
            },
            device: "a test".into(),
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
        let queued: Vec<f32> = state.queue.iter().copied().collect();
        assert_eq!(queued, [0.25, -0.25, 0.5, -0.5, 0.0, 0.0, 1.0, -1.0]);
        assert!(state.decoded_all);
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

    /// A 440 Hz tone at half scale, as a 16-bit stereo WAV file.
    fn tone_file(name: &str, milliseconds: u32) -> std::path::PathBuf {
        let rate = SILENT_RATE;
        let samples: Vec<u8> = (0..rate / 1000 * milliseconds)
            .flat_map(|n| {
                let phase = f64::from(n) * 440.0 * std::f64::consts::TAU / f64::from(rate);
                let value = (phase.sin() * 0.5 * 32767.0) as i16;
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

    #[test]
    fn a_file_plays_to_its_end_at_the_pace_of_a_device() {
        let path = tone_file("whole", 250);
        let clock = Clock::new();
        let mut audio = Audio::open_silent(clock.reporter());
        audio.play(&path, 0.0).expect("ffmpeg starts");

        wait_for("the clock to start", || clock.now().is_some());
        let began = Instant::now();
        wait_for("the middle of the file", || clock.now() >= Some(0.2));
        let mut heard = [0.0f32; 2 * 4800];
        audio.window(0.2, &mut heard);
        wait_for("the end of the file", || audio.ended());
        let took = began.elapsed().as_secs_f64();
        std::fs::remove_file(&path).expect("the file is still there");

        assert_eq!(audio.failure(), None);
        assert!((0.2..0.5).contains(&took), "a quarter second took {took} s");
        let power = heard.iter().map(|sample| sample * sample).sum::<f32>() / heard.len() as f32;
        let level = power.sqrt();
        assert!(
            (0.34..0.36).contains(&level),
            "a half-scale sine has a level near 0.354, got {level}"
        );
        assert_eq!(heard[0], heard[1], "both channels carry the tone");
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

        let now = clock.now().expect("started");
        assert!(
            (0.25..0.5).contains(&now),
            "the clock reads {now} at the end"
        );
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
