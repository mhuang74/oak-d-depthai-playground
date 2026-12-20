//! DepthAI host node: synchronized depth/RGB pairing, cell reduction, and `W3D2` emission.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use depthai::common::ImageFrameType;
use depthai::host_node::HostNodeImpl;
use depthai::{Buffer, MessageGroup};

use crate::packet::{
    FrameView, GRID_H, GRID_W, PacketMeta, SRC_H, SRC_W, WireframeProcessor,
};

#[derive(Debug, Default)]
pub struct NodeDiagnostics {
    pub last_error: Option<String>,
}

impl NodeDiagnostics {
    pub fn set_error(&mut self, message: String) {
        self.last_error = Some(message);
    }

    pub fn clear(&mut self) {
        self.last_error = None;
    }
}

/// Trailing-one-second packet clock retained across device reconnects.
pub struct PacketClock {
    seq: u64,
    timestamps: VecDeque<Instant>,
}

impl Default for PacketClock {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketClock {
    pub fn new() -> Self {
        Self {
            seq: 0,
            timestamps: VecDeque::new(),
        }
    }

    pub fn emit(&mut self, now: Instant) -> (u64, f64) {
        if let Some(cutoff) = now.checked_sub(Duration::from_secs(1)) {
            while self.timestamps.front().is_some_and(|stamp| *stamp < cutoff) {
                self.timestamps.pop_front();
            }
        }
        self.timestamps.push_back(now);
        let fps = self.timestamps.len() as f64;
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        (seq, fps)
    }
}

/// Sequence-number gap contributed by one stream.
///
/// First observation, equal, or backward sequence numbers contribute no gap and
/// only establish the new baseline.
pub fn sequence_gap(previous: Option<i64>, current: i64) -> u64 {
    match previous {
        Some(previous) if current > previous => (current - previous - 1) as u64,
        _ => 0,
    }
}

/// Absolute host-timestamp skew in microseconds.
pub fn timestamp_skew_us(depth_timestamp_ns: i64, rgb_timestamp_ns: i64) -> u64 {
    depth_timestamp_ns.abs_diff(rgb_timestamp_ns) / 1000
}

fn update_sequence_baseline(baseline: &mut Option<i64>, current: Option<i64>) -> u64 {
    match current {
        Some(current) => {
            let gap = sequence_gap(*baseline, current);
            *baseline = Some(current);
            gap
        }
        None => {
            *baseline = None;
            0
        }
    }
}

pub struct WireframeHostNode {
    processor: WireframeProcessor,
    started: Instant,
    last_depth_seq: Option<i64>,
    last_rgb_seq: Option<i64>,
    clock: Arc<Mutex<PacketClock>>,
    enabled_subscribers: Arc<AtomicUsize>,
    stabilization_hold: Arc<AtomicU8>,
    diagnostics: Arc<Mutex<NodeDiagnostics>>,
}

impl WireframeHostNode {
    pub fn new(
        clock: Arc<Mutex<PacketClock>>,
        enabled_subscribers: Arc<AtomicUsize>,
        stabilization_hold: Arc<AtomicU8>,
        diagnostics: Arc<Mutex<NodeDiagnostics>>,
    ) -> Self {
        Self {
            processor: WireframeProcessor::new(),
            started: Instant::now(),
            last_depth_seq: None,
            last_rgb_seq: None,
            clock,
            enabled_subscribers,
            stabilization_hold,
            diagnostics,
        }
    }

    fn reset_baselines(&mut self) {
        self.last_depth_seq = None;
        self.last_rgb_seq = None;
    }

    fn set_error(&self, message: String) {
        let mut diagnostics = self
            .diagnostics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        diagnostics.set_error(message);
    }

    fn clear_error(&self) {
        let mut diagnostics = self
            .diagnostics
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        diagnostics.clear();
    }

    fn process_enabled(&mut self, group: &MessageGroup) -> Result<Buffer, String> {
        let depth_frame = group
            .get_frame("depth")
            .map_err(|error| format!("host node depth get: {error}"))?
            .ok_or_else(|| "host node: missing depth input".to_string())?;
        let rgb_frame = group
            .get_frame("rgb")
            .map_err(|error| format!("host node rgb get: {error}"))?
            .ok_or_else(|| "host node: missing rgb input".to_string())?;

        if depth_frame.format() != Some(ImageFrameType::RAW16)
            || depth_frame.width() != SRC_W
            || depth_frame.height() != SRC_H
        {
            return Err(format!(
                "depth: observed {}; expected {SRC_W}x{SRC_H} RAW16",
                depth_frame.describe()
            ));
        }
        if rgb_frame.format() != Some(ImageFrameType::RGB888i)
            || rgb_frame.width() != GRID_W
            || rgb_frame.height() != GRID_H
        {
            return Err(format!(
                "rgb: observed {}; expected {GRID_W}x{GRID_H} RGB888i",
                rgb_frame.describe()
            ));
        }

        let depth_bytes = depth_frame
            .as_bytes()
            .map_err(|error| format!("depth bytes: {error}"))?;
        let depth_stride = depth_frame
            .stride()
            .map_err(|error| format!("depth stride: {error}"))? as usize;
        let rgb_bytes = rgb_frame
            .as_bytes()
            .map_err(|error| format!("rgb bytes: {error}"))?;
        let rgb_stride = rgb_frame
            .stride()
            .map_err(|error| format!("rgb stride: {error}"))? as usize;

        let depth_timestamp_ns = depth_frame
            .timestamp()
            .map_err(|error| format!("depth timestamp: {error}"))?
            .as_nanoseconds();
        let rgb_timestamp_ns = rgb_frame
            .timestamp()
            .map_err(|error| format!("rgb timestamp: {error}"))?
            .as_nanoseconds();
        let sync_skew_us = timestamp_skew_us(depth_timestamp_ns, rgb_timestamp_ns);

        let depth_seq = depth_frame.sequence_num().ok();
        let rgb_seq = rgb_frame.sequence_num().ok();
        let depth_dropped = update_sequence_baseline(&mut self.last_depth_seq, depth_seq);
        let rgb_dropped = update_sequence_baseline(&mut self.last_rgb_seq, rgb_seq);
        let dropped = depth_dropped + rgb_dropped;

        let hold = self.stabilization_hold.load(Ordering::SeqCst);
        let now = Instant::now();
        let (seq, fps) = self
            .clock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .emit(now);
        let meta = PacketMeta {
            seq,
            t_ms: self.started.elapsed().as_millis() as u64,
            fps,
            dropped,
            sync_skew_us,
        };

        let packet = self
            .processor
            .process(
                meta,
                hold,
                FrameView {
                    data: depth_bytes,
                    width: depth_frame.width(),
                    height: depth_frame.height(),
                    stride_bytes: depth_stride,
                },
                FrameView {
                    data: rgb_bytes,
                    width: rgb_frame.width(),
                    height: rgb_frame.height(),
                    stride_bytes: rgb_stride,
                },
            )
            .map_err(|error| format!("wireframe packet: {error}"))?;

        Buffer::from_bytes(&packet).map_err(|error| format!("host node buffer: {error}"))
    }
}

impl HostNodeImpl for WireframeHostNode {
    fn process_group(&mut self, group: &MessageGroup) -> Option<Buffer> {
        if self.enabled_subscribers.load(Ordering::SeqCst) == 0 {
            self.processor.reset();
            self.reset_baselines();
            return None;
        }
        match self.process_enabled(group) {
            Ok(buffer) => {
                self.clear_error();
                Some(buffer)
            }
            Err(message) => {
                self.set_error(message);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_from_bytes_round_trips_exact_bytes() {
        let payload: Vec<u8> = (0..1024).map(|index| (index % 251) as u8).collect();
        let buffer = Buffer::from_bytes(&payload).expect("buffer from bytes");
        assert_eq!(buffer.to_vec().expect("copy buffer bytes"), payload);

        let empty = Buffer::from_bytes(&[]).expect("empty buffer");
        assert_eq!(empty.to_vec().expect("copy empty buffer"), Vec::<u8>::new());
    }

    #[test]
    fn sequence_gap_cases() {
        assert_eq!(sequence_gap(None, 5), 0);
        assert_eq!(sequence_gap(Some(5), 6), 0);
        assert_eq!(sequence_gap(Some(5), 8), 2);
        assert_eq!(sequence_gap(Some(8), 2), 0);
        assert_eq!(sequence_gap(Some(5), 5), 0);
    }

    #[test]
    fn timestamp_skew_is_absolute_microseconds() {
        assert_eq!(timestamp_skew_us(5_000_000, 5_125_000), 125);
        assert_eq!(timestamp_skew_us(5_125_000, 5_000_000), 125);
        assert_eq!(timestamp_skew_us(5_000_000, 5_000_000), 0);
        assert_eq!(timestamp_skew_us(5_000_000, 5_000_999), 0);
        assert_eq!(timestamp_skew_us(5_000_000, 5_001_000), 1);
    }

    #[test]
    fn packet_clock_advances_seq_and_counts_trailing_second() {
        let mut clock = PacketClock::new();
        let base = Instant::now();
        assert_eq!(clock.emit(base), (0, 1.0));
        assert_eq!(clock.emit(base + Duration::from_millis(500)), (1, 2.0));
        assert_eq!(clock.emit(base + Duration::from_millis(1000)), (2, 3.0));
        // At 1001 ms, the timestamp at 0 ms is older than one second.
        assert_eq!(clock.emit(base + Duration::from_millis(1001)), (3, 3.0));
    }
}
