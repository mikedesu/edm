//! What the sound is doing right now, in numbers an effect can draw: the waveform, how loud
//! each band of the spectrum is, the levels of bass, middle and treble, how intense the music
//! is and how hard, and beats.

use std::collections::VecDeque;
use std::ops::Range;

use crate::audio::CHANNELS;
use crate::fft::Fft;

/// Samples in the transform behind the spectrum. At 48 kHz that is 85 ms of sound, in bins
/// 11.7 Hz apart: fine enough to tell bass notes apart, short enough to follow the music.
const SPECTRUM_SIZE: usize = 4096;

/// Samples in the transform that looks for beats: 21 ms at 48 kHz, short enough to place a
/// drum hit in time.
const BEAT_SIZE: usize = 1024;

/// Samples of waveform given to effects, for each channel.
pub const WAVE_LEN: usize = 1024;

/// Bands the spectrum is divided into, evenly spaced in pitch.
pub const BANDS: usize = 96;

/// The range of pitch the bands cover, in hertz.
const LOW_HZ: f32 = 30.0;
const HIGH_HZ: f32 = 16_000.0;

/// Where bass ends and where treble begins, in hertz.
const BASS_HZ: f32 = 150.0;
const TREBLE_HZ: f32 = 2_500.0;

/// Music gets quieter towards the top of the spectrum, even measured in bands of equal
/// musical width as here. Each octave above 1 kHz is raised by this many decibels, and each
/// octave below lowered, so that a display fills evenly. One decibel is the average slope of
/// a handful of real tracks.
const TILT_DB: f32 = 1.0;

/// The range of loudness a band is shown over, in decibels below the loudest band of late.
const RANGE_DB: f32 = 40.0;

/// How fast the memory of the loudest band fades, in decibels per second, and the level it
/// does not sink below. The floor keeps near-silence from being stretched into a full display.
const REFERENCE_FALL_DB: f32 = 2.0;
const REFERENCE_FLOOR_DB: f32 = -40.0;

/// How fast a band falls back once the sound in it stops, in full scales per second.
const BAND_FALL: f32 = 1.8;

/// How long the peak marker of a band hangs, in seconds, and how fast it falls after that.
const PEAK_HOLD: f32 = 0.35;
const PEAK_FALL: f32 = 0.9;

/// Time the bass, middle and treble levels take to fall most of the way back, in seconds.
const LEVEL_RELEASE: f32 = 0.12;

/// Time the waveform scale takes to recover most of the way after a loud passage, in seconds,
/// and the quietest peak it will stretch to full height.
const WAVE_RELEASE: f32 = 4.0;
const WAVE_FLOOR: f32 = 0.05;

/// How intense the music is, is how strong the sound is against the strongest it has been of
/// late, much as a beat is measured against the hardest of late. The memory of the strongest
/// moment fades by this many decibels a second, so a passage ten decibels quieter than the
/// one before it counts as a quiet one for half a minute, and is then the measure itself.
const INTENSITY_FALL_DB: f32 = 0.3;

/// Time the intensity takes to fall most of the way back after a strong moment, in seconds.
const INTENSITY_RELEASE: f32 = 0.25;

/// How hard the music is, as against calm, is how bright it is, where things happen in it.
/// How bright, is the share of the strength of the sound that lies in the treble: this
/// share and more is as bright as it is counted. A handful of pieces of music, calm ones and
/// hard ones, were told apart by that better than by anything else that was tried.
const BRIGHT_SHARE: f32 = 0.2;

/// Something happens when the sound is suddenly louder than a look before, the way a beat
/// is found, with eight stretches of the spectrum in the place of the bass. These are their
/// edges in hertz: an octave each, but for the lowest, which is two, since the short
/// transform cannot tell less than that apart down there.
const ONSET_EDGES_HZ: [f32; 9] = [
    30.0, 120.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16_000.0,
];

/// Only the stretches that rise by more than `ONSET_RISE_DB` decibels count, and their
/// rises, shared out over all the stretches, have to come to more than `ONSET_MEAN_DB`.
/// After that nothing counts as happening for `ONSET_GAP` seconds. The steady hiss of a
/// noise does not come to that much, and a drum does. In a recording of steady noise,
/// twice as much was seen to happen where every rise counted, however slight.
const ONSET_RISE_DB: f32 = 3.0;
const ONSET_MEAN_DB: f32 = 3.0;
const ONSET_GAP: f32 = 0.05;

/// This many things happening each second, and more, is as busy as it is counted. Where
/// less happens the music is the calmer for it, and where nothing does, as in a steady
/// noise, it is calm however bright it is.
const BUSY_RATE: f32 = 2.0;

/// Seconds that the brightness and the count of what happens look back over, most of the
/// way. How hard a piece of music is does not change from one moment to the next.
const HARD_MEMORY: f32 = 3.0;

/// A beat is bass that has at least this share of the power of the strongest bass in the last
/// `BEAT_MEMORY` seconds, having risen to at least `BEAT_RISE` times its lowest point in the
/// last `BEAT_RISE_TIME` seconds. The first asks for a hit about as hard as the others of late,
/// the second for a sudden one. Both were set by counting beats in a handful of real tracks.
const BEAT_SHARE: f32 = 0.4;
const BEAT_MEMORY: f32 = 1.0;
const BEAT_RISE: f32 = 2.0;
const BEAT_RISE_TIME: f32 = 0.06;

/// The shortest time between two beats, in seconds, and the bass power below which nothing
/// counts as one.
const BEAT_GAP: f32 = 0.18;
const BEAT_FLOOR: f32 = 1e-5;

/// Time the pulse of a beat takes to fade most of the way, in seconds.
const BEAT_FADE: f32 = 0.2;

/// The longest step in time taken at face value, in seconds. A longer one is a stall.
const MAX_STEP: f32 = 0.25;

/// What the sound is doing at one moment.
pub struct Analysis {
    /// The latest `WAVE_LEN` samples of each channel, scaled so that a loud passage spans
    /// about -1 to 1.
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    /// How loud each band is, from 0 to 1, lowest pitch first. A band rises at once and falls
    /// back smoothly.
    pub bands: Vec<f32>,
    /// The highest each band has been lately: a marker that hangs, then falls.
    pub peaks: Vec<f32>,
    /// Levels of the low, middle and high bands, from 0 to 1.
    pub bass: f32,
    pub mid: f32,
    pub treble: f32,
    /// How intense the music is, from 0 for silence to 1 for as strong as it has been at any
    /// time of late. It is the power of the sound that is measured, as for the strength of a
    /// beat, so a sound with half the power, which is three decibels down, is 0.5. It rises
    /// at once and falls back smoothly: it swells with every hit of a drum, and a quiet
    /// passage after a loud one keeps it low.
    pub intensity: f32,
    /// How hard the music is, from 0 for a calm piece to 1 for a hard one, whatever its
    /// intensity. A hard piece is bright and things happen in it. One with little treble in
    /// it is calm, and so is one in which nothing happens, like a steady noise. It is
    /// taken over the last few seconds and changes slowly.
    pub hardness: f32,
    /// The strength of the last beat, fading to 0 after it. A beat as hard as any of late is
    /// 1, a softer one less.
    pub beat: f32,
    /// Beats found so far. A change from the value last seen means a beat has come, even if
    /// frames were skipped meanwhile.
    pub beats: u64,
}

impl Analysis {
    fn silent() -> Self {
        Self {
            left: vec![0.0; WAVE_LEN],
            right: vec![0.0; WAVE_LEN],
            bands: vec![0.0; BANDS],
            peaks: vec![0.0; BANDS],
            bass: 0.0,
            mid: 0.0,
            treble: 0.0,
            intensity: 0.0,
            hardness: 0.0,
            beat: 0.0,
            beats: 0,
        }
    }

    /// Loudness at a point of the spectrum, from 0 at the lowest pitch to 1 at the highest,
    /// blended from the two bands nearest to it.
    pub fn band_at(&self, point: f32) -> f32 {
        blend(&self.bands, point)
    }

    /// The peak marker at a point of the spectrum, as `band_at`.
    pub fn peak_at(&self, point: f32) -> f32 {
        blend(&self.peaks, point)
    }
}

/// The value at `point` of the way through `values`, between the two nearest of them.
fn blend(values: &[f32], point: f32) -> f32 {
    let position = point.clamp(0.0, 1.0) * (values.len() - 1) as f32;
    let below = position.floor() as usize;
    let above = (below + 1).min(values.len() - 1);
    let share = position - below as f32;
    values[below] * (1.0 - share) + values[above] * share
}

/// One band of the spectrum: the stretch of the transform it covers, and its correction.
struct Band {
    /// First and last point of the band, in bins of the spectrum transform. Never less than
    /// one bin apart.
    bins: Range<f32>,
    /// Decibels added to the band to offset the tilt of music.
    tilt_db: f32,
}

/// Turns the latest sound into an [`Analysis`], remembering what it needs from call to call.
pub struct Analyzer {
    spectrum: Transform,
    beat: Transform,
    /// Power in each bin of the spectrum transform, with a full-scale tone at 1.
    power: Vec<f32>,
    bands: Vec<Band>,
    /// Which bands count as bass, middle and treble.
    ranges: [Range<usize>; 3],
    /// Bins of the beat transform that hold the bass.
    beat_bins: Range<f32>,
    /// The loudest band of late, in decibels.
    reference_db: f32,
    /// What the power in each bin of the spectrum transform counts for in the strength of
    /// the sound: nothing outside the range of the bands, and inside it what the tilt of
    /// music makes of its pitch.
    weights: Vec<f32>,
    /// The strength of the sound at its strongest of late.
    strongest: f32,
    /// The bin of the spectrum transform at which the treble begins.
    treble_from: usize,
    /// The strength of the sound of late, and of its treble alone: both as they have been
    /// on average over the last `HARD_MEMORY` seconds or so.
    strength_of_late: f32,
    treble_of_late: f32,
    /// The stretches of the short transform that things are seen to happen in, in bins, and
    /// how loud each was at the last look, in decibels.
    stretches: Vec<Range<f32>>,
    stretch_levels: Vec<f32>,
    /// Seconds since something last happened, and how many things have happened each
    /// second of late.
    since_onset: f32,
    onset_rate: f32,
    /// The largest sample of late.
    wave_peak: f32,
    /// Seconds each peak marker still hangs.
    peak_hold: Vec<f32>,
    /// Bass power at each recent look, with the time of the look.
    bass_history: VecDeque<(f32, f32)>,
    /// Seconds of sound looked at so far, and when the last beat was.
    time: f32,
    last_beat: f32,
    out: Analysis,
}

/// A transform with the window that goes before it and the buffers it works in.
struct Transform {
    fft: Fft,
    window: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Transform {
    fn new(size: usize) -> Self {
        // A Hann window: it fades the ends of the stretch to nothing, so that cutting the sound
        // off there does not show up as pitches that are not in it.
        let window = (0..size)
            .map(|n| 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / size as f32).cos())
            .collect();
        Self {
            fft: Fft::new(size),
            window,
            re: vec![0.0; size],
            im: vec![0.0; size],
        }
    }

    /// Transform the last `size` frames of `frames`, mixed to one channel, and write the power
    /// of each bin below half the size to `power`. A full-scale tone has power 1.
    fn power_of(&mut self, frames: &[[f32; CHANNELS]], power: &mut Vec<f32>) {
        let size = self.fft.size();
        let latest = &frames[frames.len() - size..];
        for ((re, &[left, right]), weight) in self.re.iter_mut().zip(latest).zip(&self.window) {
            *re = (left + right) * 0.5 * weight;
        }
        self.im.fill(0.0);
        self.fft.forward(&mut self.re, &mut self.im);
        // The window halves the height of a tone, and spreads its power over one and a half
        // bins. Both are undone here, so that summing bins gives the power of the sound.
        let scale = (4.0 / size as f32).powi(2) / 1.5;
        power.clear();
        power.extend(
            self.re[..size / 2]
                .iter()
                .zip(&self.im)
                .map(|(re, im)| (re * re + im * im) * scale),
        );
    }
}

/// The power in a stretch of bins. Bin `k` covers the stretch from `k - 0.5` to `k + 0.5`, and
/// a bin that is partly inside counts for that part.
fn power_in(power: &[f32], bins: &Range<f32>) -> f32 {
    let first = (bins.start + 0.5).floor().max(0.0) as usize;
    let last = ((bins.end + 0.5).floor() as usize).min(power.len().saturating_sub(1));
    (first..=last)
        .map(|k| {
            let covered = bins.end.min(k as f32 + 0.5) - bins.start.max(k as f32 - 0.5);
            power[k] * covered.max(0.0)
        })
        .sum()
}

/// The pitch at which band `index` begins, in hertz. Band `BANDS` would begin at the top.
fn band_edge_hz(index: usize) -> f32 {
    LOW_HZ * (HIGH_HZ / LOW_HZ).powf(index as f32 / BANDS as f32)
}

/// A value moved towards `target` at once if that is up, and gradually if it is down.
fn fall_towards(value: f32, target: f32, dt: f32, release: f32) -> f32 {
    if target >= value {
        target
    } else {
        target + (value - target) * (-dt / release).exp()
    }
}

impl Analyzer {
    /// An analyzer for sound at `rate` samples per second.
    pub fn new(rate: u32) -> Self {
        let rate = rate as f32;
        let bin_of = |hz: f32, size: usize| hz * size as f32 / rate;
        let bands: Vec<Band> = (0..BANDS)
            .map(|index| {
                let (low, high) = (band_edge_hz(index), band_edge_hz(index + 1));
                let centre = (low * high).sqrt();
                let (low, high) = (bin_of(low, SPECTRUM_SIZE), bin_of(high, SPECTRUM_SIZE));
                // The lowest bands are narrower than a bin. Each is widened to one bin, about
                // its middle, which reads the spectrum between the two bins nearest to it.
                let spare = (1.0 - (high - low)).max(0.0) / 2.0;
                Band {
                    bins: low - spare..high + spare,
                    tilt_db: TILT_DB * (centre / 1000.0).log2(),
                }
            })
            .collect();
        let weights = (0..SPECTRUM_SIZE / 2)
            .map(|bin| {
                let hz = bin as f32 * rate / SPECTRUM_SIZE as f32;
                if (LOW_HZ..=HIGH_HZ).contains(&hz) {
                    10f32.powf(TILT_DB * (hz / 1000.0).log2() / 10.0)
                } else {
                    0.0
                }
            })
            .collect();
        let stretches: Vec<Range<f32>> = ONSET_EDGES_HZ
            .windows(2)
            .map(|edges| bin_of(edges[0], BEAT_SIZE)..bin_of(edges[1], BEAT_SIZE))
            .collect();
        let first_above = |hz: f32| (0..BANDS).find(|&index| band_edge_hz(index) >= hz);
        let bass_end = first_above(BASS_HZ).unwrap_or(BANDS);
        let treble_start = first_above(TREBLE_HZ).unwrap_or(BANDS);
        Self {
            spectrum: Transform::new(SPECTRUM_SIZE),
            beat: Transform::new(BEAT_SIZE),
            power: Vec::with_capacity(SPECTRUM_SIZE / 2),
            bands,
            ranges: [0..bass_end, bass_end..treble_start, treble_start..BANDS],
            beat_bins: bin_of(LOW_HZ, BEAT_SIZE)..bin_of(BASS_HZ, BEAT_SIZE),
            reference_db: REFERENCE_FLOOR_DB,
            weights,
            strongest: 0.0,
            treble_from: bin_of(TREBLE_HZ, SPECTRUM_SIZE).ceil() as usize,
            strength_of_late: 0.0,
            treble_of_late: 0.0,
            // No stretch can rise above this, so the first look finds nothing happening.
            stretch_levels: vec![f32::INFINITY; stretches.len()],
            stretches,
            since_onset: 0.0,
            onset_rate: 0.0,
            wave_peak: 0.0,
            peak_hold: vec![0.0; BANDS],
            bass_history: VecDeque::new(),
            time: 0.0,
            last_beat: f32::NEG_INFINITY,
            out: Analysis::silent(),
        }
    }

    /// How many samples `update` takes: the sound up to now, as interleaved stereo.
    pub fn input_len(&self) -> usize {
        SPECTRUM_SIZE * CHANNELS
    }

    /// Forget the sound so far, as when another file starts.
    pub fn reset(&mut self) {
        let beats = self.out.beats;
        self.out = Analysis::silent();
        // The count keeps going, so that nobody mistakes the reset for a beat.
        self.out.beats = beats;
        self.reference_db = REFERENCE_FLOOR_DB;
        self.strongest = 0.0;
        (self.strength_of_late, self.treble_of_late) = (0.0, 0.0);
        self.stretch_levels.fill(f32::INFINITY);
        (self.since_onset, self.onset_rate) = (0.0, 0.0);
        self.wave_peak = 0.0;
        self.peak_hold.fill(0.0);
        self.bass_history.clear();
        self.last_beat = f32::NEG_INFINITY;
    }

    /// Take in the sound up to now and say what it is doing.
    ///
    /// `stereo` holds the latest `input_len()` samples, and `dt` is the time since the last
    /// call, in seconds.
    pub fn update(&mut self, stereo: &[f32], dt: f32) -> &Analysis {
        assert_eq!(stereo.len(), self.input_len(), "the wrong amount of sound");
        let frames = stereo.as_chunks::<CHANNELS>().0;
        let dt = dt.clamp(0.0, MAX_STEP);
        self.time += dt;

        self.take_waveform(&frames[frames.len() - WAVE_LEN..], dt);
        self.spectrum.power_of(frames, &mut self.power);
        self.take_bands(dt);
        self.beat.power_of(frames, &mut self.power);
        self.take_beat(dt);
        self.take_hardness(dt);
        &self.out
    }

    fn take_waveform(&mut self, frames: &[[f32; CHANNELS]], dt: f32) {
        let peak = frames
            .iter()
            .flatten()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        self.wave_peak = fall_towards(self.wave_peak, peak, dt, WAVE_RELEASE);
        let scale = 1.0 / self.wave_peak.max(WAVE_FLOOR);
        for (index, &[left, right]) in frames.iter().enumerate() {
            self.out.left[index] = left * scale;
            self.out.right[index] = right * scale;
        }
    }

    /// Turn the spectrum in `self.power` into band levels, peak markers, the three levels and
    /// the intensity.
    fn take_bands(&mut self, dt: f32) {
        let loudness: Vec<f32> = self
            .bands
            .iter()
            .map(|band| 10.0 * (power_in(&self.power, &band.bins) + 1e-12).log10() + band.tilt_db)
            .collect();
        let loudest = loudness.iter().copied().fold(f32::MIN, f32::max);
        self.reference_db = (self.reference_db - REFERENCE_FALL_DB * dt)
            .max(loudest)
            .max(REFERENCE_FLOOR_DB);
        let floor_db = self.reference_db - RANGE_DB;
        let levels: Vec<f32> = loudness
            .iter()
            .map(|db| ((db - floor_db) / RANGE_DB).clamp(0.0, 1.0))
            .collect();

        for (index, &level) in levels.iter().enumerate() {
            let band = &mut self.out.bands[index];
            *band = level.max(*band - BAND_FALL * dt);
            let (peak, hold) = (&mut self.out.peaks[index], &mut self.peak_hold[index]);
            if *band >= *peak {
                *peak = *band;
                *hold = PEAK_HOLD;
            } else if *hold > 0.0 {
                *hold -= dt;
            } else {
                *peak = band.max(*peak - PEAK_FALL * dt);
            }
        }

        // The level of a range is the root of the mean square of its bands, which leans
        // towards the loud ones: a single strong note counts for more than a faint wash.
        let level_of = |range: &Range<usize>| {
            let bands = &levels[range.clone()];
            let mean_square = bands.iter().map(|level| level * level).sum::<f32>();
            (mean_square / bands.len().max(1) as f32).sqrt()
        };
        let [bass, mid, treble] = &self.ranges;
        self.out.bass = fall_towards(self.out.bass, level_of(bass), dt, LEVEL_RELEASE);
        self.out.mid = fall_towards(self.out.mid, level_of(mid), dt, LEVEL_RELEASE);
        self.out.treble = fall_towards(self.out.treble, level_of(treble), dt, LEVEL_RELEASE);
        self.take_intensity(dt);
    }

    /// Turn the spectrum in `self.power` into the intensity: the strength of the sound now
    /// against the strongest it has been of late.
    fn take_intensity(&mut self, dt: f32) {
        // The power of the sound over the range of the bands, each pitch counting for what
        // the tilt makes of it, as in the bands.
        let strength: f32 = (self.power.iter().zip(&self.weights))
            .map(|(power, weight)| power * weight)
            .sum();
        // The strongest of late fades, and is never taken for less than the floor of the
        // bands: what is all but silence is not intense, however long it lasts.
        let faded = self.strongest * 10f32.powf(-INTENSITY_FALL_DB * dt / 10.0);
        self.strongest = faded
            .max(strength)
            .max(10f32.powf(REFERENCE_FLOOR_DB / 10.0));
        let intensity = strength / self.strongest;
        self.out.intensity = fall_towards(self.out.intensity, intensity, dt, INTENSITY_RELEASE);

        // How bright the sound is goes by its strength of late and that of its treble.
        let treble: f32 = (self.power.iter().zip(&self.weights))
            .skip(self.treble_from)
            .map(|(power, weight)| power * weight)
            .sum();
        let taken = 1.0 - (-dt / HARD_MEMORY).exp();
        self.strength_of_late += (strength - self.strength_of_late) * taken;
        self.treble_of_late += (treble - self.treble_of_late) * taken;
    }

    /// Look in the short spectrum in `self.power` for something happening, and say how hard
    /// the music is: how bright, where things happen.
    fn take_hardness(&mut self, dt: f32) {
        // A stretch is not heard under the range a band is shown over, so what goes on
        // down there is not seen to happen.
        let floor = self.strongest * 10f32.powf(-RANGE_DB / 10.0);
        let mut risen = 0.0;
        for (stretch, before) in self.stretches.iter().zip(&mut self.stretch_levels) {
            let level = 10.0 * power_in(&self.power, stretch).max(floor).log10();
            if level - *before > ONSET_RISE_DB {
                risen += level - *before;
            }
            *before = level;
        }
        self.since_onset += dt;
        self.onset_rate *= (-dt / HARD_MEMORY).exp();
        let sudden = risen / self.stretches.len() as f32 > ONSET_MEAN_DB;
        if sudden && self.since_onset >= ONSET_GAP {
            self.since_onset = 0.0;
            self.onset_rate += 1.0 / HARD_MEMORY;
        }

        let busy = (self.onset_rate / BUSY_RATE).min(1.0);
        let bright = if self.strength_of_late > 0.0 {
            (self.treble_of_late / self.strength_of_late / BRIGHT_SHARE).min(1.0)
        } else {
            0.0
        };
        self.out.hardness = bright * busy;
    }

    /// Look for a beat in the bass of the short spectrum in `self.power`.
    fn take_beat(&mut self, dt: f32) {
        let bass = power_in(&self.power, &self.beat_bins);
        while self
            .bass_history
            .front()
            .is_some_and(|&(time, _)| time < self.time - BEAT_MEMORY)
        {
            self.bass_history.pop_front();
        }
        let loudest = self
            .bass_history
            .iter()
            .fold(0.0f32, |loudest, &(_, bass)| loudest.max(bass));
        let just_before = self
            .bass_history
            .iter()
            .filter(|&&(time, _)| time >= self.time - BEAT_RISE_TIME)
            .fold(f32::INFINITY, |least, &(_, bass)| least.min(bass));
        let just_before = if just_before.is_finite() {
            just_before
        } else {
            0.0
        };
        self.bass_history.push_back((self.time, bass));

        let strong = bass > BEAT_FLOOR && bass >= loudest * BEAT_SHARE;
        let rising = bass >= just_before * BEAT_RISE;
        if strong && rising && self.time - self.last_beat >= BEAT_GAP {
            self.last_beat = self.time;
            self.out.beat = if loudest > 0.0 {
                (bass / loudest).min(1.0)
            } else {
                1.0
            };
            self.out.beats += 1;
        } else {
            self.out.beat *= (-dt / BEAT_FADE).exp();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const FPS: f32 = 60.0;

    fn tone(hz: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize)
            .map(|n| amplitude * (std::f32::consts::TAU * hz * n as f32 / RATE as f32).sin())
            .collect()
    }

    /// Show `signal` to `analyzer` the way a player would: sixty looks a second, each at the
    /// sound up to that moment. `each` sees the analysis after every look.
    fn play(analyzer: &mut Analyzer, signal: &[f32], each: impl FnMut(&Analysis)) {
        play_at(FPS, analyzer, signal, each);
    }

    /// The same at any number of looks a second.
    fn play_at(fps: f32, analyzer: &mut Analyzer, signal: &[f32], mut each: impl FnMut(&Analysis)) {
        let looks = (signal.len() as f32 / RATE as f32 * fps) as usize;
        let mut stereo = vec![0.0; analyzer.input_len()];
        for look in 1..=looks {
            let end = (look as f32 / fps * RATE as f32) as usize;
            let frames = stereo.len() / CHANNELS;
            for (index, frame) in stereo.as_chunks_mut::<CHANNELS>().0.iter_mut().enumerate() {
                let sample = (end + index)
                    .checked_sub(frames)
                    .map_or(0.0, |position| signal[position]);
                *frame = [sample, sample];
            }
            each(analyzer.update(&stereo, 1.0 / fps));
        }
    }

    /// The analysis after `signal` has played through.
    fn after(signal: &[f32]) -> Analyzer {
        let mut analyzer = Analyzer::new(RATE);
        play(&mut analyzer, signal, |_| {});
        analyzer
    }

    fn loudest_band(analysis: &Analysis) -> usize {
        (0..BANDS)
            .max_by(|&a, &b| analysis.bands[a].total_cmp(&analysis.bands[b]))
            .expect("there are bands")
    }

    #[test]
    fn bands_run_from_the_lowest_pitch_to_the_highest() {
        assert_eq!(band_edge_hz(0), LOW_HZ);
        assert!((band_edge_hz(BANDS) - HIGH_HZ).abs() < 1.0);
        assert!((0..BANDS).all(|index| band_edge_hz(index) < band_edge_hz(index + 1)));

        let analyzer = Analyzer::new(RATE);
        assert!(
            analyzer
                .bands
                .iter()
                .all(|band| band.bins.end - band.bins.start >= 0.999)
        );
        let [bass, mid, treble] = &analyzer.ranges;
        assert!(bass.start == 0 && bass.end == mid.start);
        assert!(mid.end == treble.start && treble.end == BANDS);
        assert!(!bass.is_empty() && !mid.is_empty() && !treble.is_empty());
    }

    #[test]
    fn silence_shows_nothing() {
        let analyzer = after(&[0.0; RATE as usize / 2]);
        let analysis = &analyzer.out;
        assert!(analysis.bands.iter().all(|&band| band == 0.0));
        assert!(analysis.left.iter().all(|&sample| sample == 0.0));
        assert_eq!(
            (analysis.bass, analysis.mid, analysis.treble),
            (0.0, 0.0, 0.0)
        );
        assert_eq!((analysis.intensity, analysis.hardness), (0.0, 0.0));
        assert_eq!((analysis.beat, analysis.beats), (0.0, 0));
    }

    #[test]
    fn a_tone_lights_the_band_at_its_pitch() {
        let analyzer = after(&tone(1000.0, 0.5, 0.5));
        let analysis = &analyzer.out;
        let loudest = loudest_band(analysis);
        assert!(
            band_edge_hz(loudest) <= 1000.0 && 1000.0 <= band_edge_hz(loudest + 1),
            "band {loudest} starts at {} Hz",
            band_edge_hz(loudest)
        );
        assert!(analysis.bands[loudest] > 0.99);
        // An octave away there is next to nothing.
        let per_octave = BANDS as f32 / (HIGH_HZ / LOW_HZ).log2();
        let octave = per_octave.round() as usize;
        assert!(analysis.bands[loudest - octave] < 0.1);
        assert!(analysis.bands[loudest + octave] < 0.1);
    }

    #[test]
    fn a_low_tone_is_found_although_its_band_is_narrower_than_a_bin() {
        let analyzer = after(&tone(41.2, 0.5, 0.5));
        let loudest = loudest_band(&analyzer.out);
        let centre = (band_edge_hz(loudest) * band_edge_hz(loudest + 1)).sqrt();
        assert!(
            (35.0..48.0).contains(&centre),
            "loudest band is at {centre} Hz"
        );
    }

    #[test]
    fn a_quiet_tone_fills_the_display_as_a_loud_one_does() {
        let quiet = after(&tone(1000.0, 0.02, 0.5));
        assert!(quiet.out.bands[loudest_band(&quiet.out)] > 0.9);
        let peak = quiet
            .out
            .left
            .iter()
            .fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!((0.3..=1.0).contains(&peak), "waveform peaks at {peak}");

        let loud = after(&tone(1000.0, 1.0, 0.5));
        let peak = loud
            .out
            .left
            .iter()
            .fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!((0.99..=1.0).contains(&peak), "waveform peaks at {peak}");
    }

    #[test]
    fn a_band_falls_back_smoothly_and_its_peak_hangs() {
        let mut signal = tone(1000.0, 0.5, 0.5);
        let loudest = loudest_band(&after(&signal).out);
        signal.extend(vec![0.0; RATE as usize]);

        let mut analyzer = Analyzer::new(RATE);
        let (mut bands, mut peaks) = (Vec::new(), Vec::new());
        play(&mut analyzer, &signal, |analysis| {
            bands.push(analysis.bands[loudest]);
            peaks.push(analysis.peaks[loudest]);
        });
        // Looks 30 to 90 cover the second of silence. The transform still holds some of the
        // tone for the first 85 ms of it.
        let silent = &bands[36..];
        assert!(
            silent.windows(2).all(|pair| pair[1] <= pair[0]),
            "{silent:?}"
        );
        let step = silent[0] - silent[1];
        assert!(
            (step - BAND_FALL / FPS).abs() < 1e-3,
            "falls by {step} a look"
        );
        assert_eq!(*bands.last().expect("looks"), 0.0);

        // A quarter of a second into the silence the band is well down, the peak is not.
        assert!(
            bands[45] < 0.75 && peaks[45] > 0.95,
            "{} {}",
            bands[45],
            peaks[45]
        );
        assert!(peaks.windows(2).skip(36).all(|pair| pair[1] <= pair[0]));
        assert!(*peaks.last().expect("looks") < 0.5);
    }

    #[test]
    fn bass_and_treble_follow_their_ends_of_the_spectrum() {
        let low = after(&tone(60.0, 0.5, 0.5));
        assert!(low.out.bass > 0.4, "bass {}", low.out.bass);
        assert!(low.out.treble < 0.05, "treble {}", low.out.treble);

        // A single high tone is a small part of the treble: one band in twenty-eight.
        let high = after(&tone(8000.0, 0.5, 0.5));
        assert!(high.out.treble > 0.15, "treble {}", high.out.treble);
        assert!(high.out.bass < 0.05, "bass {}", high.out.bass);
        assert!(high.out.mid < 0.05, "mid {}", high.out.mid);
    }

    /// Drum hits: a 60 Hz thump that dies away, every `period` seconds, over a hum too faint
    /// to count as a beat when it sets in.
    fn drums(period: f32, seconds: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize)
            .map(|n| {
                let time = n as f32 / RATE as f32;
                // The first hit comes after a quarter of a second.
                let thump = if time < 0.25 {
                    0.0
                } else {
                    0.8 * (-((time - 0.25) % period) / 0.05).exp()
                };
                let hum = 0.002;
                (thump + hum) * (std::f32::consts::TAU * 60.0 * time).sin()
            })
            .collect()
    }

    #[test]
    fn every_drum_hit_is_a_beat() {
        for (period, expected) in [(0.5, 10), (0.4, 12), (0.25, 19)] {
            let mut analyzer = Analyzer::new(RATE);
            let mut pulses = Vec::new();
            play(&mut analyzer, &drums(period, 5.0), |analysis| {
                pulses.push(analysis.beat)
            });
            assert_eq!(
                analyzer.out.beats, expected,
                "hits every {period} s for five seconds"
            );
            let full = pulses.iter().filter(|&&pulse| pulse > 0.99).count() as u64;
            assert_eq!(
                full, expected,
                "hits of equal strength each give a full pulse"
            );
            assert!(pulses.iter().all(|pulse| (0.0..=1.0).contains(pulse)));
        }
    }

    #[test]
    fn a_steady_tone_is_one_beat_at_most() {
        let analyzer = after(&tone(60.0, 0.8, 5.0));
        assert!(analyzer.out.beats <= 1, "{} beats", analyzer.out.beats);
        assert!(analyzer.out.beat < 0.01, "the pulse has faded");
    }

    #[test]
    fn a_reset_forgets_the_sound_but_not_the_count_of_beats() {
        let mut analyzer = after(&drums(0.5, 2.0));
        let beats = analyzer.out.beats;
        assert!(beats > 0);
        assert!(analyzer.strongest > 0.0);
        analyzer.reset();
        assert!(analyzer.out.bands.iter().all(|&band| band == 0.0));
        assert_eq!(analyzer.out.beats, beats);
        assert_eq!(analyzer.reference_db, REFERENCE_FLOOR_DB);
        assert_eq!((analyzer.out.intensity, analyzer.strongest), (0.0, 0.0));
        assert_eq!((analyzer.out.hardness, analyzer.onset_rate), (0.0, 0.0));
        assert_eq!(
            (analyzer.strength_of_late, analyzer.treble_of_late),
            (0.0, 0.0)
        );
        // The first look after it finds nothing happening, whatever the sound and however
        // long it is since the look before.
        first_look(&mut analyzer);
        assert_eq!(analyzer.onset_rate, 0.0);
    }

    /// Show an analyzer a loud, high tone, a quarter of a second after its last look.
    fn first_look(analyzer: &mut Analyzer) {
        let frames = analyzer.input_len() / CHANNELS;
        let stereo: Vec<f32> = (tone(8000.0, 0.5, 0.2)[..frames].iter())
            .flat_map(|&sample| [sample, sample])
            .collect();
        analyzer.update(&stereo, 0.25);
    }

    #[test]
    fn a_steady_sound_is_as_intense_as_it_gets_however_loud_it_is() {
        assert!(after(&tone(1000.0, 0.5, 0.5)).out.intensity > 0.99);
        assert!(after(&tone(1000.0, 0.02, 0.5)).out.intensity > 0.99);
        assert!(after(&tone(60.0, 1.0, 0.5)).out.intensity > 0.99);
        // But what is all but silence is not intense, however long it lasts: at sixty
        // decibels under full it is twenty under the floor, which is a hundredth of the
        // power.
        let faint = after(&tone(1000.0, 0.001, 0.5)).out.intensity;
        assert!((faint - 0.01).abs() < 0.003, "{faint}");
    }

    #[test]
    fn a_sound_with_half_the_power_of_the_one_before_it_is_half_as_intense() {
        // Half the power is the height of the wave over the root of two.
        for (share, height) in [(0.5, 0.5 / 2f32.sqrt()), (0.1, 0.5 / 10f32.sqrt())] {
            let mut signal = tone(1000.0, 0.5, 1.0);
            signal.extend(tone(1000.0, height, 2.0));
            let intensity = after(&signal).out.intensity;
            // In the two seconds since, the memory of the louder sound has faded by 0.6
            // decibels, which makes what follows it 15 % more intense.
            let due = share * 10f32.powf(2.0 * INTENSITY_FALL_DB / 10.0);
            assert!(
                (intensity / due - 1.0).abs() < 0.05,
                "{intensity} for {share} of the power, where {due} was due"
            );
        }
    }

    #[test]
    fn a_quiet_passage_counts_as_quiet_for_a_while_and_is_then_the_measure_itself() {
        let mut analyzer = after(&tone(1000.0, 0.5, 0.5));
        // From here on a tenth of the power, which is ten decibels down. The analyzer is
        // shown the same stretch of it again and again, a quarter of a second at a time.
        let quiet = tone(1000.0, 0.5 / 10f32.sqrt(), 0.2);
        let frames = analyzer.input_len() / CHANNELS;
        let stereo: Vec<f32> = quiet[quiet.len() - frames..]
            .iter()
            .flat_map(|&sample| [sample, sample])
            .collect();
        let seen: Vec<f32> = (0..160)
            .map(|_| analyzer.update(&stereo, 0.25).intensity)
            .collect();
        // Two seconds on it is a tenth as intense, all but.
        assert!((seen[7] - 0.115).abs() < 0.01, "{}", seen[7]);
        // Ten seconds on the memory has faded by three decibels: it is twice that.
        assert!((seen[39] - 0.2).abs() < 0.01, "{}", seen[39]);
        // After 33 seconds nothing louder is remembered, and it is as intense as it gets.
        assert!(
            seen[127] < 0.99 && seen[139] > 0.99,
            "{} {}",
            seen[127],
            seen[139]
        );
        // Once it has fallen to where the quiet passage is, it only ever rises.
        assert!(seen[8..].windows(2).all(|pair| pair[1] >= pair[0]));
        assert!(seen.iter().all(|&intensity| intensity <= 1.0));
    }

    #[test]
    fn a_drum_hit_makes_the_intensity_jump_and_it_falls_back_smoothly() {
        let mut analyzer = Analyzer::new(RATE);
        let mut seen = Vec::new();
        play(&mut analyzer, &drums(0.5, 3.0), |analysis| {
            seen.push(analysis.intensity)
        });
        // The hits come at a quarter of a second and every half second after: the third
        // of them at look 75.
        let peak = seen[75..85].iter().copied().fold(0.0f32, f32::max);
        assert!(
            peak > 0.9,
            "a hit as hard as the one before it comes to {peak}"
        );
        // Just before the next one, the thump has long died away, and the intensity is
        // most of the way down.
        assert!((0.05..0.4).contains(&seen[103]), "{}", seen[103]);
        // It never drops: from one look to the next it keeps the share that the time it
        // takes to fall back allows.
        let kept = (-1.0 / FPS / INTENSITY_RELEASE).exp();
        for pair in seen.windows(2) {
            assert!(
                pair[1] >= pair[0] * kept - 1e-4,
                "{} then {}",
                pair[0],
                pair[1]
            );
        }
        assert!(seen.iter().all(|intensity| (0.0..=1.0).contains(intensity)));
    }

    #[test]
    fn a_low_note_counts_for_less_in_the_intensity_than_a_high_one_as_in_the_bands() {
        // The tilt gives a decibel for every octave: from 60 Hz up to 8 kHz that is seven
        // octaves, and a fifth of the power.
        let mut signal = tone(8000.0, 0.5, 0.5);
        signal.extend(tone(60.0, 0.5, 1.0));
        let intensity = after(&signal).out.intensity;
        let octaves = (8000.0f32 / 60.0).log2();
        let due = 10f32.powf(-(TILT_DB * octaves - INTENSITY_FALL_DB) / 10.0);
        assert!(
            (intensity / due - 1.0).abs() < 0.1,
            "{intensity}, where {due} was due"
        );
        // And what is outside the range of the bands counts for next to nothing: a tone
        // above them is as good as silence.
        let above = after(&tone(20_000.0, 0.5, 0.5)).out.intensity;
        assert!(above < 0.1, "{above}");
        // Nor does a rumble under them, of which a tone is the measure here.
        let mut signal = tone(1000.0, 0.5, 0.5);
        signal.extend(tone(15.0, 0.5, 1.0));
        let below = after(&signal).out.intensity;
        assert!(below < 0.05, "{below}");
    }

    /// Hiss: noise with as much in it at one pitch as at another, from -1 to 1. It is the
    /// same every time.
    fn hiss(seconds: f32) -> Vec<f32> {
        let mut bits = 0x2545_F491u32;
        (0..(seconds * RATE as f32) as usize)
            .map(|_| {
                bits ^= bits << 13;
                bits ^= bits >> 17;
                bits ^= bits << 5;
                (bits >> 8) as f32 / (1 << 23) as f32 - 1.0
            })
            .collect()
    }

    /// Bursts of hiss that die away, one every `period` seconds: a bright sound, in which
    /// something happens each time.
    fn bursts(period: f32, seconds: f32) -> Vec<f32> {
        (hiss(seconds).iter().enumerate())
            .map(|(n, sample)| {
                let time = n as f32 / RATE as f32;
                0.5 * sample * (-(time % period) / 0.03).exp()
            })
            .collect()
    }

    /// Two signals laid one over the other.
    fn both(one: &[f32], other: &[f32]) -> Vec<f32> {
        one.iter().zip(other).map(|(a, b)| a + b).collect()
    }

    #[test]
    fn music_that_is_bright_and_busy_is_hard() {
        // The first look of all finds nothing happening: there is no look before it for
        // the sound to be louder than.
        let mut fresh = Analyzer::new(RATE);
        first_look(&mut fresh);
        assert_eq!((fresh.onset_rate, fresh.out.hardness), (0.0, 0.0));

        // Harder than hard there is not: eight bursts a second of nothing but hiss.
        let hardest = after(&bursts(0.125, 4.0)).out.hardness;
        assert!((0.9..=1.0).contains(&hardest), "{hardest}");

        let analyzer = after(&bursts(0.25, 4.0));
        assert!(analyzer.out.hardness > 0.9, "{}", analyzer.out.hardness);
        // Four things happen each second. The count looks back three seconds, most of the
        // way, and after four it has got to 2.7.
        assert!(
            (2.3..3.1).contains(&analyzer.onset_rate),
            "{} a second",
            analyzer.onset_rate
        );
    }

    #[test]
    fn a_sound_in_which_nothing_happens_is_calm_however_bright_it_is() {
        // A high tone. Its beginning is the one thing that happens in it.
        let whistle = after(&tone(8000.0, 0.5, 4.0));
        assert!(whistle.out.hardness < 0.1, "{}", whistle.out.hardness);
        assert!(whistle.onset_rate < 0.2, "{}", whistle.onset_rate);
        // A steady hiss, which is brighter than any music. Its level never stands still,
        // one look to the next, but in no stretch of the spectrum does it rise by much.
        let steady: Vec<f32> = hiss(4.0).iter().map(|sample| 0.3 * sample).collect();
        let steady = after(&steady);
        assert!(steady.out.hardness < 0.1, "{}", steady.out.hardness);
        assert!(steady.onset_rate < 0.2, "{}", steady.onset_rate);
        assert!(steady.treble_of_late > 0.8 * steady.strength_of_late);
    }

    #[test]
    fn music_with_no_treble_in_it_is_calm_however_busy_it_is() {
        // Drums and nothing else: four hits a second, all of them counted.
        let analyzer = after(&drums(0.25, 4.0));
        assert!(analyzer.out.hardness < 0.05, "{}", analyzer.out.hardness);
        assert!(
            (2.3..3.1).contains(&analyzer.onset_rate),
            "{} a second",
            analyzer.onset_rate
        );
    }

    #[test]
    fn the_more_of_the_sound_is_treble_the_harder_it_is() {
        let bright = bursts(0.25, 4.0);
        // The same bursts over a tone that is no treble. With the tone at this height about
        // a tenth of the strength of the whole is treble, which is half of what counts as
        // all the way bright. With the tone twice as high it has four times the power.
        let under = |height: f32| after(&both(&bright, &tone(1000.0, height, 4.0)));
        let (half, less) = (under(0.32), under(0.64));
        assert!(
            (0.3..0.7).contains(&half.out.hardness),
            "{}",
            half.out.hardness
        );
        let ratio = half.out.hardness / less.out.hardness;
        assert!(
            (2.5..5.0).contains(&ratio),
            "{} and {}",
            half.out.hardness,
            less.out.hardness
        );
        // The bursts are heard through the tone: as much happens as without it.
        assert!((2.3..3.1).contains(&less.onset_rate), "{}", less.onset_rate);
    }

    #[test]
    fn the_less_happens_the_calmer_the_music_is() {
        // A burst every two seconds, where two a second count as busy. The count is taken
        // just before the next one is due, when it is at its lowest: a sixth of busy.
        let slow = after(&bursts(2.0, 11.98));
        assert!(
            (0.1..0.3).contains(&slow.out.hardness),
            "{}",
            slow.out.hardness
        );
        // One a second is nearer to busy, and two a second are there.
        let (faster, busy) = (after(&bursts(1.0, 11.98)), after(&bursts(0.5, 11.98)));
        assert!(
            faster.out.hardness > 1.5 * slow.out.hardness && faster.out.hardness < 0.8,
            "{}",
            faster.out.hardness
        );
        assert!(busy.out.hardness > 0.85, "{}", busy.out.hardness);
    }

    #[test]
    fn what_is_far_under_the_sound_is_not_seen_to_happen() {
        // Quiet bursts, a fiftieth as high as the ones before. By themselves they are all
        // there is, and every one of them is something happening.
        let quiet: Vec<f32> = (bursts(0.25, 4.0).iter())
            .map(|sample| sample * 0.02)
            .collect();
        let alone = after(&quiet);
        assert!(
            (2.3..3.1).contains(&alone.onset_rate),
            "{} a second",
            alone.onset_rate
        );
        // Under a loud tone they are below the range that a band is shown over, and nothing
        // is seen to happen.
        let under = after(&both(&quiet, &tone(1000.0, 0.64, 4.0)));
        assert!(under.onset_rate < 0.2, "{} a second", under.onset_rate);
    }

    /// Eight tones, one in each of the stretches that things are seen to happen in. Twice a
    /// second, just after a look, they get louder for a quarter of a second: four of them
    /// by `some` decibels and the four between them by `others`.
    fn swells(some: f32, others: f32, seconds: f32) -> Vec<f32> {
        let pitches = [60.0, 180.0, 375.0, 750.0, 1500.0, 3000.0, 6000.0, 12_000.0];
        (0..(seconds * RATE as f32) as usize)
            .map(|n| {
                let time = n as f32 / RATE as f32;
                let swollen = (0.001..0.251).contains(&(time % 0.5));
                (pitches.iter().enumerate())
                    .map(|(index, hz)| {
                        let up = if index % 2 == 0 { some } else { others };
                        let height = if swollen { 10f32.powf(up / 20.0) } else { 1.0 };
                        0.05 * height * (std::f32::consts::TAU * hz * time).sin()
                    })
                    .sum()
            })
            .collect()
    }

    #[test]
    fn a_swell_that_is_slight_in_half_of_the_spectrum_is_not_something_happening() {
        // All eight stretches rise by four and a half decibels: that is something.
        let all = after(&swells(4.5, 4.5, 4.0));
        assert!(all.onset_rate > 1.0, "{} a second", all.onset_rate);
        // Four of them rise by as much and four by less than counts. Shared out over
        // the eight, what counts is too little.
        let half = after(&swells(4.5, 2.9, 4.0));
        assert!(half.onset_rate < 0.05, "{} a second", half.onset_rate);
        // And nothing happens where all of them rise by less than counts, though taken
        // together that is more than in the case before.
        let slight = after(&swells(2.9, 2.9, 4.0));
        assert!(slight.onset_rate < 0.05, "{} a second", slight.onset_rate);
    }

    #[test]
    fn how_hard_the_music_is_does_not_change_from_one_moment_to_the_next() {
        // Four seconds of bright bursts, and then a moment of a low tone and no more.
        let mut signal = bursts(0.25, 4.0);
        let hard = after(&signal).out.hardness;
        signal.extend(tone(100.0, 0.5, 0.2));
        let a_moment_on = after(&signal).out.hardness;
        assert!(
            a_moment_on > 0.7 * hard,
            "{hard}, and {a_moment_on} a fifth of a second into a low tone"
        );
        // Six seconds of it are another matter.
        signal.extend(tone(100.0, 0.5, 6.0));
        let later = after(&signal).out.hardness;
        assert!(later < 0.1, "{later} six seconds on");
    }

    #[test]
    fn as_much_is_seen_to_happen_at_any_number_of_looks_a_second() {
        let signal = bursts(0.25, 4.0);
        let rate_at = |fps: f32| {
            let mut analyzer = Analyzer::new(RATE);
            play_at(fps, &mut analyzer, &signal, |_| {});
            analyzer.onset_rate
        };
        let (slow, usual, fast) = (rate_at(30.0), rate_at(60.0), rate_at(120.0));
        assert!(
            (slow / usual - 1.0).abs() < 0.15 && (fast / usual - 1.0).abs() < 0.15,
            "{slow} a second at 30 looks, {usual} at 60, {fast} at 120"
        );
    }

    #[test]
    fn points_between_bands_are_blended() {
        let mut analysis = Analysis::silent();
        analysis.bands[0] = 1.0;
        analysis.bands[1] = 0.5;
        analysis.bands[BANDS - 1] = 0.25;
        assert_eq!(analysis.band_at(0.0), 1.0);
        assert_eq!(analysis.band_at(1.0), 0.25);
        assert_eq!(analysis.band_at(7.0), 0.25);
        let half_a_band = 0.5 / (BANDS - 1) as f32;
        assert!((analysis.band_at(half_a_band) - 0.75).abs() < 1e-4);
    }
}
