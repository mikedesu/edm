//! Media clock: where playback is, in seconds of media time.
//!
//! The clock free-runs on the monotonic clock. When an audio player is attached it steers the
//! clock with the positions it reports, so video follows what is actually heard.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A report further than this from the current estimate is a jump, not jitter.
const SNAP_THRESHOLD: f64 = 0.1;

/// Share of each report blended into the estimate. Reports arrive rounded to 10 ms, so a single
/// one is too coarse to follow directly.
const BLEND: f64 = 0.1;

/// Reports are ignored for this long after a resume, while the audio player still extrapolates
/// across the time it was stopped.
const SETTLE: Duration = Duration::from_millis(250);

#[derive(Default)]
struct State {
    /// Media time minus seconds since the origin. `None` until the clock is started.
    offset: Option<f64>,
    ignore_reports_until: Option<Instant>,
}

pub struct Clock {
    origin: Instant,
    state: Arc<Mutex<State>>,
    frozen: Option<f64>,
}

/// Handle that lets another thread steer the clock.
pub struct Reporter {
    origin: Instant,
    state: Arc<Mutex<State>>,
}

impl Clock {
    /// A clock that does not run until `start_at` is called or a position is reported.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            state: Arc::default(),
            frozen: None,
        }
    }

    pub fn reporter(&self) -> Reporter {
        Reporter {
            origin: self.origin,
            state: Arc::clone(&self.state),
        }
    }

    /// Current media time, or `None` if the clock has not started.
    pub fn now(&self) -> Option<f64> {
        if self.frozen.is_some() {
            return self.frozen;
        }
        let offset = self.state.lock().unwrap().offset?;
        Some(self.origin.elapsed().as_secs_f64() + offset)
    }

    /// Start, or restart, the clock so that it reads `media_time` now.
    pub fn start_at(&mut self, media_time: f64) {
        self.state.lock().unwrap().offset = Some(media_time - self.origin.elapsed().as_secs_f64());
    }

    pub fn pause(&mut self) {
        self.frozen = self.now();
    }

    pub fn resume(&mut self) {
        if let Some(media_time) = self.frozen.take() {
            let mut state = self.state.lock().unwrap();
            state.offset = Some(media_time - self.origin.elapsed().as_secs_f64());
            state.ignore_reports_until = Some(Instant::now() + SETTLE);
        }
    }
}

impl Reporter {
    /// Report that playback is at `media_time` now.
    pub fn report(&self, media_time: f64) {
        let now = Instant::now();
        let measured = media_time - now.duration_since(self.origin).as_secs_f64();
        let mut state = self.state.lock().unwrap();
        if state.ignore_reports_until.is_some_and(|until| now < until) {
            return;
        }
        state.offset = Some(steer(state.offset, measured));
    }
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
    fn report_starts_the_clock() {
        let clock = Clock::new();
        clock.reporter().report(7.0);
        let now = clock.now().expect("report starts the clock");
        assert!((7.0..7.5).contains(&now), "got {now}");
    }
}
