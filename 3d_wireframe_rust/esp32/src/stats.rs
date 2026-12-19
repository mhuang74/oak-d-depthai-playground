//! Cumulative SPI monitor counters and five-second summaries.

use core::fmt;

pub const SUMMARY_PERIOD_MS: u64 = 5_000;
pub const STREAMING_WINDOW_MS: u64 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Streaming,
    Stalled,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Streaming => "STREAMING",
            Self::Stalled => "STALLED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortKind {
    Timeout,
    Crc,
    Protocol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstFrame {
    pub bytes: u32,
    pub magic: Option<[u8; 2]>,
}

impl fmt::Display for FirstFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "W3F1 seq=1 bytes={} magic=", self.bytes)?;
        write_magic(f, self.magic)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub uptime_ms: u64,
    pub state: State,
    pub frames: u64,
    pub fps_x10: u32,
    pub last_ms: Option<u64>,
    pub bytes: u64,
    pub last_bytes: u32,
    pub min_bytes: u32,
    pub max_bytes: u32,
    pub timeouts: u64,
    pub crc_errors: u64,
    pub protocol_errors: u64,
    pub incomplete: u64,
    pub size_errors: u64,
    pub bad_magic: u64,
    pub magic: Option<[u8; 2]>,
}

fn write_magic(f: &mut fmt::Formatter<'_>, magic: Option<[u8; 2]>) -> fmt::Result {
    match magic {
        Some([high, low]) => write!(f, "{:02X}{:02X}", high, low),
        None => f.write_str("----"),
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "W3S1 uptime_ms={} state={} frames={} fps_x10={} last_ms=",
            self.uptime_ms,
            self.state.as_str(),
            self.frames,
            self.fps_x10
        )?;
        match self.last_ms {
            Some(last_ms) => write!(f, "{}", last_ms)?,
            None => f.write_str("NA")?,
        }
        write!(
            f,
            " bytes={} last_bytes={} min_bytes={} max_bytes={} timeouts={} crc_errors={} protocol_errors={} incomplete={} size_errors={} bad_magic={} magic=",
            self.bytes,
            self.last_bytes,
            self.min_bytes,
            self.max_bytes,
            self.timeouts,
            self.crc_errors,
            self.protocol_errors,
            self.incomplete,
            self.size_errors,
            self.bad_magic
        )?;
        write_magic(f, self.magic)
    }
}

#[derive(Debug, Clone)]
pub struct Stats {
    frames: u64,
    bytes: u64,
    last_bytes: u32,
    min_bytes: u32,
    max_bytes: u32,
    last_complete_ms: Option<u64>,
    timeouts: u64,
    crc_errors: u64,
    protocol_errors: u64,
    incomplete: u64,
    size_errors: u64,
    bad_magic: u64,
    magic: Option<[u8; 2]>,
    first_frame_sent: bool,
    window_start_ms: u64,
    window_frames: u64,
}

impl Stats {
    pub fn new(boot_ms: u64) -> Self {
        Self {
            frames: 0,
            bytes: 0,
            last_bytes: 0,
            min_bytes: 0,
            max_bytes: 0,
            last_complete_ms: None,
            timeouts: 0,
            crc_errors: 0,
            protocol_errors: 0,
            incomplete: 0,
            size_errors: 0,
            bad_magic: 0,
            magic: None,
            first_frame_sent: false,
            window_start_ms: boot_ms,
            window_frames: 0,
        }
    }

    pub fn record_complete(
        &mut self,
        now_ms: u64,
        size: u32,
        magic: Option<[u8; 2]>,
    ) -> Option<FirstFrame> {
        self.frames += 1;
        self.window_frames += 1;
        self.bytes += size as u64;
        self.last_bytes = size;
        if self.frames == 1 {
            self.min_bytes = size;
            self.max_bytes = size;
        } else {
            self.min_bytes = self.min_bytes.min(size);
            self.max_bytes = self.max_bytes.max(size);
        }
        self.last_complete_ms = Some(now_ms);
        self.magic = magic;
        if magic != Some([0xFF, 0xD8]) {
            self.bad_magic += 1;
        }
        if !self.first_frame_sent {
            self.first_frame_sent = true;
            Some(FirstFrame { bytes: size, magic })
        } else {
            None
        }
    }

    pub fn record_abort(
        &mut self,
        kind: AbortKind,
        received_payload_bytes: u64,
        declared_size: u32,
    ) {
        match kind {
            AbortKind::Timeout => self.timeouts += 1,
            AbortKind::Crc => self.crc_errors += 1,
            AbortKind::Protocol => self.protocol_errors += 1,
        }
        if received_payload_bytes > 0 && received_payload_bytes != declared_size as u64 {
            self.incomplete += 1;
            self.size_errors += 1;
        }
    }

    pub fn record_protocol_failure(&mut self) {
        self.protocol_errors += 1;
    }

    pub fn record_timeout(&mut self) {
        self.timeouts += 1;
    }

    pub fn record_crc_failure(&mut self) {
        self.crc_errors += 1;
    }

    /// Build the summary for the current five-second window and reset only the
    /// FPS window.
    pub fn summary(&mut self, now_ms: u64, uptime_ms: u64) -> Summary {
        let elapsed_ms = now_ms.saturating_sub(self.window_start_ms);
        let fps_x10 = if elapsed_ms == 0 {
            0
        } else {
            let numerator = self.window_frames as u128 * 10_000;
            let rounded = (numerator + elapsed_ms as u128 / 2) / elapsed_ms as u128;
            rounded.min(u32::MAX as u128) as u32
        };

        let last_ms = self
            .last_complete_ms
            .map(|completed| now_ms.saturating_sub(completed));
        let state = match last_ms {
            None => State::Idle,
            Some(age) if age <= STREAMING_WINDOW_MS => State::Streaming,
            Some(_) => State::Stalled,
        };

        let summary = Summary {
            uptime_ms,
            state,
            frames: self.frames,
            fps_x10,
            last_ms,
            bytes: self.bytes,
            last_bytes: self.last_bytes,
            min_bytes: self.min_bytes,
            max_bytes: self.max_bytes,
            timeouts: self.timeouts,
            crc_errors: self.crc_errors,
            protocol_errors: self.protocol_errors,
            incomplete: self.incomplete,
            size_errors: self.size_errors,
            bad_magic: self.bad_magic,
            magic: self.magic,
        };

        self.window_start_ms = now_ms;
        self.window_frames = 0;
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::format;

    #[test]
    fn fps_window_rounding_and_reset() {
        let mut stats = Stats::new(0);
        for index in 0..10 {
            let first = stats.record_complete(3_000 + index * 100, (100 + index) as u32, Some([0xFF, 0xD8]));
            assert_eq!(first.is_some(), index == 0);
        }
        let summary = stats.summary(5333, 5333);
        // 10 * 10000 / 5333 = 18.75... -> 19
        assert_eq!(summary.fps_x10, 19);
        assert_eq!(summary.frames, 10);
        assert_eq!(summary.state, State::Streaming);
        assert_eq!(summary.last_ms, Some(5333 - 3900));
        assert_eq!(summary.bytes, 1045);
        assert_eq!(summary.last_bytes, 109);
        assert_eq!(summary.min_bytes, 100);
        assert_eq!(summary.max_bytes, 109);
        assert_eq!(summary.magic, Some([0xFF, 0xD8]));
        assert_eq!(summary.bad_magic, 0);
        assert_eq!(
            format!("{summary}"),
            "W3S1 uptime_ms=5333 state=STREAMING frames=10 fps_x10=19 last_ms=1433 bytes=1045 last_bytes=109 min_bytes=100 max_bytes=109 timeouts=0 crc_errors=0 protocol_errors=0 incomplete=0 size_errors=0 bad_magic=0 magic=FFD8"
        );

        // Window reset only: cumulative counters persist, no frames since.
        let second = stats.summary(6666, 6666);
        assert_eq!(second.fps_x10, 0);
        assert_eq!(second.frames, 10);
        assert_eq!(second.bytes, 1045);
    }

    #[test]
    fn idle_streaming_stalled_transitions() {
        let mut stats = Stats::new(0);
        let idle = stats.summary(5000, 5000);
        assert_eq!(idle.state, State::Idle);
        assert_eq!(idle.last_ms, None);
        assert_eq!(idle.min_bytes, 0);
        assert_eq!(idle.max_bytes, 0);
        assert_eq!(idle.magic, None);
        assert!(format!("{idle}").contains("last_ms=NA"));
        assert!(format!("{idle}").ends_with("magic=----"));

        assert!(stats.record_complete(6000, 50, Some([0xFF, 0xD8])).is_some());
        let streaming = stats.summary(8000, 8000);
        assert_eq!(streaming.state, State::Streaming);
        assert_eq!(streaming.last_ms, Some(2000));

        let stalled = stats.summary(8001, 8001);
        assert_eq!(stalled.state, State::Stalled);
        assert_eq!(stalled.last_ms, Some(2001));
    }

    #[test]
    fn aborts_and_bad_magic_are_counted() {
        let mut stats = Stats::new(0);
        stats.record_abort(AbortKind::Timeout, 200, 500);
        stats.record_abort(AbortKind::Crc, 0, 500);
        stats.record_abort(AbortKind::Protocol, 500, 500);
        stats.record_protocol_failure();
        stats.record_complete(100, 7, Some([0x00, 0x00]));
        let summary = stats.summary(100, 100);
        assert_eq!(summary.timeouts, 1);
        assert_eq!(summary.crc_errors, 1);
        assert_eq!(summary.protocol_errors, 2);
        assert_eq!(summary.incomplete, 1);
        assert_eq!(summary.size_errors, 1);
        assert_eq!(summary.bad_magic, 1);
        assert_eq!(summary.magic, Some([0x00, 0x00]));
    }

    #[test]
    fn first_frame_logged_once_with_magic_or_dashes() {
        let mut stats = Stats::new(0);
        let first = stats.record_complete(10, 1234, Some([0xFF, 0xD8])).unwrap();
        assert_eq!(format!("{first}"), "W3F1 seq=1 bytes=1234 magic=FFD8");
        assert!(stats.record_complete(20, 42, None).is_none());
        let mut stats = Stats::new(0);
        let first = stats.record_complete(10, 1, None).unwrap();
        assert_eq!(format!("{first}"), "W3F1 seq=1 bytes=1 magic=----");
    }
}
