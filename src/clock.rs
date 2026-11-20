//! Media clock: where playback is, in seconds of media time.
//!
//! The clock free-runs on the monotonic clock. When sound is playing, the sound output steers
//! the clock with the position of what is being heard, so pictures follow the sound.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

/// A report further than this from the current estimate is a jump, not jitter.
const SNAP_THRESHOLD: f64 = 0.1;

/// Share of each report blended into the estimate. The delay a sound device reports wobbles by
/// a few milliseconds from one buffer to the next, so a single report is too coarse to follow.
const BLEND: f64 = 0.1;

/// Media time minus seconds since the origin. `None` until the clock is started.
type Offset = Arc<Mutex<Option<f64>>>;

pub struct Clock {
    origin: Instant,
    offset: Offset,
    frozen: Option<f64>,
}

/// Handle that lets another thread steer the clock.
pub struct Reporter {
    origin: Instant,
    offset: Offset,
}

impl Clock {
    /// A clock that does not run until `start_at` is called or a position is reported.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            offset: Arc::default(),
            frozen: None,
        }
    }

    pub fn reporter(&self) -> Reporter {
        Reporter {
            origin: self.origin,
            offset: Arc::clone(&self.offset),
        }
    }

    /// Current media time, or `None` if the clock has not started.
    pub fn now(&self) -> Option<f64> {
        if self.frozen.is_some() {
            return self.frozen;
        }
        let offset = (*lock(&self.offset))?;
        Some(self.origin.elapsed().as_secs_f64() + offset)
    }

    /// Start, or restart, the clock so that it reads `media_time` now.
    pub fn start_at(&mut self, media_time: f64) {
        *lock(&self.offset) = Some(media_time - self.origin.elapsed().as_secs_f64());
    }

    /// Move the clock to `media_time`, running or paused as it is.
    pub fn seek(&mut self, media_time: f64) {
        if self.frozen.is_some() {
            self.frozen = Some(media_time);
        } else {
            self.start_at(media_time);
        }
    }

    /// Move the clock by `by` seconds, running or paused as it is, and whether it has been
    /// started or not: what it would have called `t` it calls `t + by` from now on. This is
    /// for going from the time of one file to that of the next while the sound plays on.
    /// Unlike a seek, it keeps what the clock has learned from the reports so far.
    pub fn shift(&mut self, by: f64) {
        if let Some(frozen) = &mut self.frozen {
            *frozen += by;
        }
        if let Some(offset) = lock(&self.offset).as_mut() {
            *offset += by;
        }
    }

    pub fn pause(&mut self) {
        self.frozen = self.now();
    }

    pub fn resume(&mut self) {
        if let Some(media_time) = self.frozen.take() {
            self.start_at(media_time);
        }
    }
}

impl Reporter {
    /// Report that playback is at `media_time` now, continuing from earlier reports. The
    /// difference from the current estimate is smoothed in, unless it is too large to be jitter.
    pub fn report(&self, media_time: f64) {
        let measured = self.measure(media_time);
        let mut offset = lock(&self.offset);
        *offset = Some(steer(*offset, measured));
    }

    /// Report that playback is at `media_time` now, and that this does not continue from
    /// earlier reports: playback has just started, moved, or stalled. It is adopted as it is.
    pub fn restart(&self, media_time: f64) {
        *lock(&self.offset) = Some(self.measure(media_time));
    }

    fn measure(&self, media_time: f64) -> f64 {
        media_time - self.origin.elapsed().as_secs_f64()
    }
}

/// The sound device's thread reports through this lock, so a panic elsewhere must not take the
/// clock down with it. The value is a plain number and is never left half-written.
fn lock(offset: &Offset) -> std::sync::MutexGuard<'_, Option<f64>> {
    offset.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Blend a newly measured offset into the current one, or adopt it outright after a jump.
fn steer(current: Option<f64>, measured: f64) -> f64 {
    match current {
        Some(offset) if (measured - offset).abs() < SNAP_THRESHOLD => {
            offset + BLEND * (measured - offset)
        }
        _ => measured,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn first_report_is_adopted() {
        assert_eq!(steer(None, 12.5), 12.5);
    }

    #[test]
    fn jitter_is_blended_not_followed() {
        let steered = steer(Some(10.0), 10.01);
        assert!((steered - 10.001).abs() < 1e-9, "got {steered}");
    }

    #[test]
    fn jump_is_adopted_outright() {
        assert_eq!(steer(Some(10.0), 15.0), 15.0);
    }

    #[test]
    fn clock_is_unset_until_started() {
        let mut clock = Clock::new();
        assert_eq!(clock.now(), None);
        clock.start_at(5.0);
        let now = clock.now().expect("started");
        assert!((5.0..5.5).contains(&now), "got {now}");
    }

    #[test]
    fn pause_freezes_and_resume_continues_from_there() {
        let mut clock = Clock::new();
        clock.start_at(3.0);
        clock.pause();
        let frozen = clock.now().expect("started");
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(clock.now(), Some(frozen));
        clock.resume();
        let resumed = clock.now().expect("started");
        assert!(
            resumed >= frozen && resumed < frozen + 0.02,
            "resumed at {resumed}, froze at {frozen}"
        );
    }

    #[test]
    fn a_seek_moves_the_clock_whether_it_runs_or_not() {
        let mut clock = Clock::new();
        clock.start_at(3.0);
        clock.seek(40.0);
        let now = clock.now().expect("started");
        assert!((40.0..40.5).contains(&now), "got {now}");

        clock.pause();
        clock.seek(90.0);
        assert_eq!(clock.now(), Some(90.0));
        clock.resume();
        let now = clock.now().expect("started");
        assert!((90.0..90.5).contains(&now), "got {now}");
    }

    #[test]
    fn a_shift_moves_the_clock_by_so_much_whether_it_runs_or_not() {
        let mut clock = Clock::new();
        clock.shift(-5.0);
        assert_eq!(
            clock.now(),
            None,
            "a clock that has not started has nothing to move"
        );

        clock.start_at(180.0);
        clock.shift(-179.5);
        let now = clock.now().expect("started");
        assert!((0.5..0.6).contains(&now), "got {now}");

        clock.pause();
        clock.seek(100.0);
        clock.shift(-99.0);
        assert_eq!(clock.now(), Some(1.0));
        clock.resume();
        let now = clock.now().expect("started");
        assert!((1.0..1.1).contains(&now), "got {now}");
    }

    #[test]
    fn report_starts_the_clock() {
        let clock = Clock::new();
        clock.reporter().report(7.0);
        let now = clock.now().expect("report starts the clock");
        assert!((7.0..7.5).contains(&now), "got {now}");
    }

    #[test]
    fn a_report_close_to_the_estimate_only_nudges_it() {
        let mut clock = Clock::new();
        clock.start_at(10.0);
        clock.reporter().report(10.05);
        let now = clock.now().expect("started");
        assert!((10.0..10.03).contains(&now), "got {now}");
    }

    #[test]
    fn a_restart_is_adopted_even_when_close_to_the_estimate() {
        let mut clock = Clock::new();
        clock.start_at(10.0);
        clock.reporter().restart(10.05);
        let now = clock.now().expect("started");
        assert!((10.05..10.08).contains(&now), "got {now}");
    }
}
