//! Sound, through an `ffplay` child process that doubles as the master clock.
//!
//! `ffplay -stats` prints its playback position to stderr about every 30 ms. Reading that back
//! keeps video locked to the sound without decoding or mixing audio here. This is a stopgap:
//! effects that react to the music will need the samples in this process.

use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Child, ChildStderr, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::clock::Reporter;
use crate::media::die_with_parent;

/// How often to check whether the player has exited while waiting for it.
const EXIT_POLL: Duration = Duration::from_millis(10);

pub struct Audio {
    child: Child,
}

impl Audio {
    /// Play the sound of `path` from `start` seconds at `volume` percent, reporting positions
    /// to `reporter`. `container_start` is the timestamp of the start of the file, which
    /// ffplay's positions include.
    pub fn spawn(
        path: &Path,
        start: f64,
        volume: u8,
        container_start: f64,
        reporter: Reporter,
    ) -> io::Result<Self> {
        let mut command = Command::new("ffplay");
        // `-stats` keeps the position line coming even though the log level hides the rest.
        command.args([
            "-nodisp",
            "-autoexit",
            "-vn",
            "-sn",
            "-loglevel",
            "error",
            "-stats",
        ]);
        command.args(["-volume", &volume.to_string()]);
        if start > 0.0 {
            command.args(["-ss", &format!("{start:.3}")]);
        }
        command.arg("-i").arg(path);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        die_with_parent(&mut command);

        let mut child = command.spawn()?;
        let status = child.stderr.take().expect("stderr was piped");
        thread::spawn(move || follow_position(status, container_start, &reporter));
        Ok(Self { child })
    }

    pub fn has_exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Stop or continue playback. The player has no control channel, so it is suspended whole.
    pub fn set_paused(&mut self, paused: bool) {
        let signal = if paused { libc::SIGSTOP } else { libc::SIGCONT };
        // SAFETY: signals a child this value owns and has not reaped.
        unsafe { libc::kill(self.child.id() as libc::pid_t, signal) };
    }

    /// Let buffered sound play out for up to `grace`, then stop.
    pub fn finish(mut self, grace: Duration) {
        let deadline = Instant::now() + grace;
        while !self.has_exited() && Instant::now() < deadline {
            thread::sleep(EXIT_POLL);
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Feed every position ffplay prints into the clock, until ffplay closes its stderr.
fn follow_position(status: ChildStderr, container_start: f64, reporter: &Reporter) {
    let mut status = BufReader::new(status);
    let mut chunk = Vec::new();
    loop {
        chunk.clear();
        // Status lines end in a carriage return and overwrite each other.
        match status.read_until(b'\r', &mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        // Error messages end in a newline and can precede a status line in the same chunk.
        let text = String::from_utf8_lossy(&chunk);
        let line = text.rsplit('\n').next().unwrap_or_default();
        if let Some(position) = parse_position(line) {
            reporter.report(position - container_start);
        }
    }
}

/// Playback position in seconds from an ffplay status line such as
/// `   1.41 M-A:  0.000 fd=   0 aq=    0KB vq=    0KB sq=    0B f=0/0`.
fn parse_position(line: &str) -> Option<f64> {
    if !line.contains(" fd=") {
        return None;
    }
    line.split_whitespace()
        .next()?
        .parse::<f64>()
        .ok()
        .filter(|position| position.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_is_read_from_a_status_line() {
        let line = "   1.41 M-A:  0.000 fd=   0 aq=    0KB vq=    0KB sq=    0B f=0/0   \r";
        assert_eq!(parse_position(line), Some(1.41));
    }

    #[test]
    fn position_may_be_negative_just_after_start() {
        let line = "  -0.04 M-A:  0.000 fd=   0 aq=   15KB vq=    0KB sq=    0B f=0/0   ";
        assert_eq!(parse_position(line), Some(-0.04));
    }

    #[test]
    fn position_is_absent_before_the_clock_starts() {
        assert_eq!(
            parse_position("    nan    :  0.000 fd=   0 aq=    0KB vq=    0KB sq=    0B f=0/0"),
            None
        );
        assert_eq!(
            parse_position("    nan M-A:    nan fd=   0 aq=   13KB vq=    0KB sq=    0B f=0/0"),
            None
        );
    }

    #[test]
    fn other_output_is_not_a_position() {
        assert_eq!(
            parse_position("[opus @ 0x55d0] Error parsing the packet header."),
            None
        );
        assert_eq!(parse_position("12.5"), None);
        assert_eq!(parse_position(""), None);
    }
}
