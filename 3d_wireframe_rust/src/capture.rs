//! DepthAI v3.12 capture graph and latest-wins frame service.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use depthai::camera::{CameraNode, CameraOutputConfig, ImageFrame, OutputQueue};
use depthai::common::{CameraBoardSocket, ImageFrameType, ResizeMode};
use depthai::output::{Input, Output};
use depthai::pipeline::Node;
use depthai::{
    Colormap, Datatype, Device, DevicePlatform, ImageManipNode, ImageManipResizeMode, InputQueue,
    MessageQueue, Pipeline, SPIOutNode, StereoDepthNode, StereoFilterConfig, StereoPresetMode,
    VideoEncoderNode, VideoEncoderProfile,
};
use serde::Serialize;
use tokio::sync::broadcast;

use crate::packet::{GRID_H, GRID_W, SRC_H, SRC_W};
use crate::wireframe_node::{NodeDiagnostics, PacketClock, WireframeHostNode};

pub const GRID_STRIDE: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MedianFilter {
    #[serde(rename = "MEDIAN_OFF")]
    Off,
    #[serde(rename = "KERNEL_3x3")]
    Kernel3x3,
    #[serde(rename = "KERNEL_5x5")]
    Kernel5x5,
    #[serde(rename = "KERNEL_7x7")]
    Kernel7x7,
}

impl MedianFilter {
    pub fn raw(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::Kernel3x3 => 3,
            Self::Kernel5x5 => 5,
            Self::Kernel7x7 => 7,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "MEDIAN_OFF",
            Self::Kernel3x3 => "KERNEL_3x3",
            Self::Kernel5x5 => "KERNEL_5x5",
            Self::Kernel7x7 => "KERNEL_7x7",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "MEDIAN_OFF" => Some(Self::Off),
            "KERNEL_3x3" => Some(Self::Kernel3x3),
            "KERNEL_5x5" => Some(Self::Kernel5x5),
            "KERNEL_7x7" => Some(Self::Kernel7x7),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TemporalPersistency {
    #[serde(rename = "PERSISTENCY_OFF")]
    PersistencyOff,
    #[serde(rename = "VALID_8_OUT_OF_8")]
    Valid8OutOf8,
    #[serde(rename = "VALID_2_IN_LAST_3")]
    Valid2InLast3,
    #[serde(rename = "VALID_2_IN_LAST_4")]
    Valid2InLast4,
    #[serde(rename = "VALID_2_OUT_OF_8")]
    Valid2OutOf8,
    #[serde(rename = "VALID_1_IN_LAST_2")]
    Valid1InLast2,
    #[serde(rename = "VALID_1_IN_LAST_5")]
    Valid1InLast5,
    #[serde(rename = "VALID_1_IN_LAST_8")]
    Valid1InLast8,
}

impl TemporalPersistency {
    pub fn raw(self) -> i32 {
        match self {
            Self::PersistencyOff => 0,
            Self::Valid8OutOf8 => 1,
            Self::Valid2InLast3 => 2,
            Self::Valid2InLast4 => 3,
            Self::Valid2OutOf8 => 4,
            Self::Valid1InLast2 => 5,
            Self::Valid1InLast5 => 6,
            Self::Valid1InLast8 => 7,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PersistencyOff => "PERSISTENCY_OFF",
            Self::Valid8OutOf8 => "VALID_8_OUT_OF_8",
            Self::Valid2InLast3 => "VALID_2_IN_LAST_3",
            Self::Valid2InLast4 => "VALID_2_IN_LAST_4",
            Self::Valid2OutOf8 => "VALID_2_OUT_OF_8",
            Self::Valid1InLast2 => "VALID_1_IN_LAST_2",
            Self::Valid1InLast5 => "VALID_1_IN_LAST_5",
            Self::Valid1InLast8 => "VALID_1_IN_LAST_8",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "PERSISTENCY_OFF" => Some(Self::PersistencyOff),
            "VALID_8_OUT_OF_8" => Some(Self::Valid8OutOf8),
            "VALID_2_IN_LAST_3" => Some(Self::Valid2InLast3),
            "VALID_2_IN_LAST_4" => Some(Self::Valid2InLast4),
            "VALID_2_OUT_OF_8" => Some(Self::Valid2OutOf8),
            "VALID_1_IN_LAST_2" => Some(Self::Valid1InLast2),
            "VALID_1_IN_LAST_5" => Some(Self::Valid1InLast5),
            "VALID_1_IN_LAST_8" => Some(Self::Valid1InLast8),
            _ => None,
        }
    }
}

impl Default for TemporalPersistency {
    fn default() -> Self {
        Self::Valid2InLast4
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TemporalConfig {
    pub enabled: bool,
    pub persistency: TemporalPersistency,
    pub alpha: f64,
    pub delta: i32,
}

impl Default for TemporalConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            persistency: TemporalPersistency::Valid2InLast4,
            alpha: 0.4,
            delta: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SpatialConfig {
    pub enabled: bool,
    pub hole_filling_radius: u8,
    pub alpha: f64,
    pub delta: i32,
    pub num_iterations: i32,
}

impl Default for SpatialConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hole_filling_radius: 2,
            alpha: 0.5,
            delta: 0,
            num_iterations: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct DepthConfig {
    pub confidence: u8,
    pub median: MedianFilter,
    pub speckle: bool,
    pub temporal: TemporalConfig,
    pub spatial: SpatialConfig,
}

impl Default for DepthConfig {
    fn default() -> Self {
        Self {
            confidence: 200,
            median: MedianFilter::Kernel7x7,
            speckle: true,
            temporal: TemporalConfig::default(),
            spatial: SpatialConfig::default(),
        }
    }
}

impl DepthConfig {
    pub fn stereo_filter_config(&self) -> StereoFilterConfig {
        StereoFilterConfig {
            confidence: self.confidence as i32,
            median: self.median.raw(),
            speckle: self.speckle,
            temporal_enabled: self.temporal.enabled,
            temporal_persistency: self.temporal.persistency.raw(),
            temporal_alpha: self.temporal.alpha as f32,
            temporal_delta: self.temporal.delta,
            spatial_enabled: self.spatial.enabled,
            spatial_hole_filling_radius: self.spatial.hole_filling_radius as i32,
            spatial_alpha: self.spatial.alpha as f32,
            spatial_delta: self.spatial.delta,
            spatial_num_iterations: self.spatial.num_iterations,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DepthConfigUpdate {
    pub confidence: Option<serde_json::Value>,
    pub median: Option<serde_json::Value>,
    pub speckle: Option<serde_json::Value>,
    pub temporal: Option<serde_json::Value>,
    pub spatial: Option<serde_json::Value>,
}

fn normalize_confidence(value: &serde_json::Value) -> u8 {
    let Some(number) = value.as_f64() else {
        return 200;
    };
    if !number.is_finite() {
        return 200;
    }
    number.trunc().clamp(0.0, 255.0) as u8
}

fn finite_number(value: &serde_json::Value) -> Option<f64> {
    let number = value.as_f64()?;
    number.is_finite().then_some(number)
}

fn normalize_alpha(value: &serde_json::Value, default: f64) -> f64 {
    finite_number(value)
        .map(|number| number.clamp(0.1, 1.0))
        .unwrap_or(default)
}

fn normalize_int_clamp(value: &serde_json::Value, lo: f64, hi: f64, default: i32) -> i32 {
    finite_number(value)
        .map(|number| number.trunc().clamp(lo, hi) as i32)
        .unwrap_or(default)
}

fn normalize_bool(value: &serde_json::Value, default: bool) -> bool {
    value.as_bool().unwrap_or(default)
}

fn merge_temporal(current: TemporalConfig, value: &serde_json::Value) -> TemporalConfig {
    let Some(object) = value.as_object() else {
        return TemporalConfig::default();
    };
    let enabled = match object.get("enabled") {
        None | Some(serde_json::Value::Null) => current.enabled,
        Some(value) => normalize_bool(value, true),
    };
    let persistency = match object.get("persistency") {
        None | Some(serde_json::Value::Null) => current.persistency,
        Some(value) => value
            .as_str()
            .and_then(TemporalPersistency::from_name)
            .unwrap_or_default(),
    };
    let alpha = match object.get("alpha") {
        None | Some(serde_json::Value::Null) => current.alpha,
        Some(value) => normalize_alpha(value, 0.4),
    };
    let delta = match object.get("delta") {
        None | Some(serde_json::Value::Null) => current.delta,
        Some(value) => normalize_int_clamp(value, 0.0, 100.0, 0),
    };
    TemporalConfig {
        enabled,
        persistency,
        alpha,
        delta,
    }
}

fn merge_spatial(current: SpatialConfig, value: &serde_json::Value) -> SpatialConfig {
    let Some(object) = value.as_object() else {
        return SpatialConfig::default();
    };
    let enabled = match object.get("enabled") {
        None | Some(serde_json::Value::Null) => current.enabled,
        Some(value) => normalize_bool(value, false),
    };
    let hole_filling_radius = match object.get("hole_filling_radius") {
        None | Some(serde_json::Value::Null) => current.hole_filling_radius,
        Some(value) => normalize_int_clamp(value, 0.0, 5.0, 2) as u8,
    };
    let alpha = match object.get("alpha") {
        None | Some(serde_json::Value::Null) => current.alpha,
        Some(value) => normalize_alpha(value, 0.5),
    };
    let delta = match object.get("delta") {
        None | Some(serde_json::Value::Null) => current.delta,
        Some(value) => normalize_int_clamp(value, 0.0, 100.0, 0),
    };
    let num_iterations = match object.get("num_iterations") {
        None | Some(serde_json::Value::Null) => current.num_iterations,
        Some(value) => normalize_int_clamp(value, 1.0, 5.0, 1),
    };
    SpatialConfig {
        enabled,
        hole_filling_radius,
        alpha,
        delta,
        num_iterations,
    }
}

impl DepthConfigUpdate {
    pub fn apply(self, current: DepthConfig) -> DepthConfig {
        let confidence = match self.confidence.as_ref() {
            None | Some(serde_json::Value::Null) => current.confidence,
            Some(value) => normalize_confidence(value),
        };
        let median = match self.median.as_ref() {
            None | Some(serde_json::Value::Null) => current.median,
            Some(value) => value
                .as_str()
                .and_then(MedianFilter::from_name)
                .unwrap_or(MedianFilter::Kernel7x7),
        };
        let speckle = match self.speckle.as_ref() {
            None | Some(serde_json::Value::Null) => current.speckle,
            Some(value) => value.as_bool().unwrap_or(true),
        };
        let temporal = match self.temporal.as_ref() {
            None | Some(serde_json::Value::Null) => current.temporal,
            Some(value) => merge_temporal(current.temporal, value),
        };
        let spatial = match self.spatial.as_ref() {
            None | Some(serde_json::Value::Null) => current.spatial,
            Some(value) => merge_spatial(current.spatial, value),
        };
        DepthConfig {
            confidence,
            median,
            speckle,
            temporal,
            spatial,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StabilizationConfig {
    pub validity_hold: u8,
}

impl Default for StabilizationConfig {
    fn default() -> Self {
        Self { validity_hold: 2 }
    }
}

#[derive(Debug, Clone, Default)]
pub struct StabilizationConfigUpdate {
    pub validity_hold: Option<serde_json::Value>,
}

fn normalize_validity_hold(value: &serde_json::Value) -> u8 {
    let Some(number) = value.as_f64() else {
        return 2;
    };
    if !number.is_finite() {
        return 2;
    }
    number.round().clamp(0.0, 5.0) as u8
}

impl StabilizationConfigUpdate {
    pub fn apply(self, current: StabilizationConfig) -> StabilizationConfig {
        let validity_hold = match self.validity_hold.as_ref() {
            None | Some(serde_json::Value::Null) => current.validity_hold,
            Some(value) => normalize_validity_hold(value),
        };
        StabilizationConfig { validity_hold }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Intrinsics {
    pub fx: f64,
    pub fy: f64,
    pub cx: f64,
    pub cy: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceMeta {
    pub name: String,
    pub mxid: String,
    pub platform: String,
    pub usb: String,
    pub depthai: String,
    pub cameras: Vec<String>,
    pub intrinsics: Intrinsics,
}

#[derive(Debug, Clone, Serialize)]
pub struct Grid {
    pub cols: u32,
    pub rows: u32,
    pub stride: u32,
    pub src_w: u32,
    pub src_h: u32,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            cols: GRID_W,
            rows: GRID_H,
            stride: GRID_STRIDE,
            src_w: SRC_W,
            src_h: SRC_H,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub state: String,
    pub error: Option<String>,
    pub frame_error: Option<String>,
    pub device: Option<DeviceMeta>,
    pub intrinsics: Option<Intrinsics>,
    pub grid: Grid,
    pub depth_config: DepthConfig,
    pub stabilization: StabilizationConfig,
    pub frames_sent: u64,
    pub fps: f64,
    pub subscribers: usize,
    pub preview_subscribers: usize,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: "starting".to_string(),
            error: None,
            frame_error: None,
            device: None,
            intrinsics: None,
            grid: Grid::default(),
            depth_config: DepthConfig::default(),
            stabilization: StabilizationConfig::default(),
            frames_sent: 0,
            fps: 0.0,
            subscribers: 0,
            preview_subscribers: 0,
        }
    }
}

struct Shared {
    status: RwLock<Status>,
    stop: AtomicBool,
    reconnect: AtomicBool,
    enabled_subscribers: Arc<AtomicUsize>,
    stabilization_hold: Arc<AtomicU8>,
    preview_subscribers: AtomicUsize,
    frames_tx: broadcast::Sender<Bytes>,
    preview_tx: broadcast::Sender<Bytes>,
    pending_depth_config: Mutex<Option<DepthConfig>>,
    #[cfg(test)]
    reconnect_count: AtomicUsize,
}

impl Shared {
    fn new(status: Status) -> Self {
        let (frames_tx, _) = broadcast::channel(1);
        let (preview_tx, _) = broadcast::channel(1);
        let stabilization_hold = Arc::new(AtomicU8::new(status.stabilization.validity_hold));
        Self {
            status: RwLock::new(status),
            stop: AtomicBool::new(false),
            reconnect: AtomicBool::new(false),
            enabled_subscribers: Arc::new(AtomicUsize::new(0)),
            stabilization_hold,
            preview_subscribers: AtomicUsize::new(0),
            frames_tx,
            preview_tx,
            pending_depth_config: Mutex::new(None),
            #[cfg(test)]
            reconnect_count: AtomicUsize::new(0),
        }
    }

    fn current_depth_config(&self) -> DepthConfig {
        self.status
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .depth_config
    }

    fn store_pending_depth_config(&self, config: DepthConfig) {
        *self
            .pending_depth_config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(config);
    }

    fn take_pending_depth_config(&self) -> Option<DepthConfig> {
        self.pending_depth_config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    fn write_status<R>(&self, f: impl FnOnce(&mut Status) -> R) -> R {
        let mut guard = self
            .status
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard)
    }

    fn snapshot(&self) -> Status {
        let mut status = self
            .status
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        status.subscribers = self.enabled_subscribers.load(Ordering::SeqCst);
        status.preview_subscribers = self.preview_subscribers.load(Ordering::SeqCst);
        status
    }

    fn mark_running(&self, meta: &DeviceMeta) {
        self.write_status(|status| {
            status.state = "running".to_string();
            status.error = None;
            status.frame_error = None;
            status.device = Some(meta.clone());
            status.intrinsics = Some(meta.intrinsics);
        });
    }

    fn mark_reconnecting(&self) {
        self.write_status(|status| {
            status.state = "reconnecting".to_string();
            status.error = None;
            status.frame_error = None;
            status.device = None;
            status.intrinsics = None;
        });
    }

    fn mark_error(&self, message: &str) {
        self.write_status(|status| {
            status.state = "error".to_string();
            status.error = Some(message.to_string());
            status.frame_error = None;
            status.device = None;
            status.intrinsics = None;
        });
    }

    fn mark_stopped(&self) {
        self.write_status(|status| {
            status.state = "stopped".to_string();
        });
    }

    fn update_frame_success(&self, frames_sent: u64, fps: f64) {
        self.write_status(|status| {
            status.frames_sent = frames_sent;
            status.fps = fps;
            status.frame_error = None;
        });
    }

    fn update_frame_error(&self, message: String, fps: f64) {
        self.write_status(|status| {
            status.fps = fps;
            status.frame_error = Some(message);
        });
    }

    fn update_fps(&self, fps: f64) {
        self.write_status(|status| status.fps = fps);
    }
}

struct ThreadControl {
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    done: Arc<(Mutex<bool>, Condvar)>,
}

#[derive(Clone)]
pub struct CaptureHandle {
    shared: Arc<Shared>,
    control: Option<Arc<ThreadControl>>,
}

impl CaptureHandle {
    fn from_shared(shared: Arc<Shared>, control: Option<Arc<ThreadControl>>) -> Self {
        Self { shared, control }
    }

    pub fn start(fps: f32) -> Self {
        let shared = Arc::new(Shared::new(Status::default()));
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let shared_child = Arc::clone(&shared);
        let done_child = Arc::clone(&done);
        let handle = std::thread::Builder::new()
            .name("oak-capture".to_string())
            .spawn(move || {
                let _done_guard = DoneGuard(done_child);
                capture_thread_main(shared_child, fps);
            })
            .expect("failed to spawn oak-capture thread");
        let control = Arc::new(ThreadControl {
            thread: Mutex::new(Some(handle)),
            done,
        });
        Self::from_shared(shared, Some(control))
    }

    pub fn health(&self) -> Status {
        self.shared.snapshot()
    }

    pub fn health_json(&self) -> serde_json::Value {
        serde_json::to_value(self.health()).unwrap_or(serde_json::Value::Null)
    }

    pub fn hello(&self) -> serde_json::Value {
        #[derive(Serialize)]
        struct Hello<'a> {
            #[serde(rename = "type")]
            kind: &'static str,
            protocol: u32,
            #[serde(flatten)]
            status: &'a Status,
        }
        let status = self.health();
        serde_json::to_value(Hello {
            kind: "hello",
            protocol: 2,
            status: &status,
        })
        .unwrap_or_else(|_| serde_json::json!({"type": "hello", "protocol": 2}))
    }

    pub fn request_reconnect(&self) {
        self.shared.reconnect.store(true, Ordering::SeqCst);
        #[cfg(test)]
        self.shared.reconnect_count.fetch_add(1, Ordering::SeqCst);
        self.shared.mark_reconnecting();
    }

    pub fn set_depth_config(&self, update: DepthConfigUpdate) -> DepthConfig {
        let config = self.shared.write_status(|status| {
            let next = update.apply(status.depth_config);
            status.depth_config = next;
            next
        });
        self.shared.store_pending_depth_config(config);
        config
    }

    pub fn current_depth_config(&self) -> DepthConfig {
        self.shared.current_depth_config()
    }

    pub fn set_stabilization_config(
        &self,
        update: StabilizationConfigUpdate,
    ) -> StabilizationConfig {
        let config = self.shared.write_status(|status| {
            let next = update.apply(status.stabilization);
            status.stabilization = next;
            next
        });
        self.shared
            .stabilization_hold
            .store(config.validity_hold, Ordering::SeqCst);
        config
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let Some(control) = self.control.as_ref() else {
            return;
        };
        let (lock, condvar) = &*control.done;
        let guard = lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (guard, _timeout) = condvar
            .wait_timeout_while(guard, Duration::from_secs(5), |done| !*done)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !*guard {
            drop(guard);
            eprintln!("oak-capture stop timed out after 5s; detaching thread");
            if let Ok(mut thread) = control.thread.lock() {
                let _ = thread.take();
            }
            return;
        }
        drop(guard);
        if let Ok(mut thread) = control.thread.lock() {
            if let Some(handle) = thread.take() {
                let _ = handle.join();
            }
        }
    }

    pub fn subscribe_frames(&self) -> (FrameGuard, broadcast::Receiver<Bytes>) {
        self.shared.enabled_subscribers.fetch_add(1, Ordering::SeqCst);
        let rx = self.shared.frames_tx.subscribe();
        (
            FrameGuard {
                shared: Arc::clone(&self.shared),
            },
            rx,
        )
    }

    pub fn subscribe_preview(&self) -> (PreviewGuard, broadcast::Receiver<Bytes>) {
        self.shared
            .preview_subscribers
            .fetch_add(1, Ordering::SeqCst);
        let rx = self.shared.preview_tx.subscribe();
        (
            PreviewGuard {
                shared: Arc::clone(&self.shared),
            },
            rx,
        )
    }

    #[cfg(test)]
    pub fn mock() -> Self {
        Self::from_shared(Arc::new(Shared::new(Status::default())), None)
    }

    #[cfg(test)]
    pub fn publish_frame(&self, bytes: impl Into<Bytes>) {
        let _ = self.shared.frames_tx.send(bytes.into());
    }

    #[cfg(test)]
    pub fn publish_preview(&self, bytes: impl Into<Bytes>) {
        let _ = self.shared.preview_tx.send(bytes.into());
    }

    #[cfg(test)]
    pub fn reconnect_count(&self) -> usize {
        self.shared.reconnect_count.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn set_mock_status(&self, update: impl FnOnce(&mut Status)) {
        self.shared.write_status(update);
    }

    #[cfg(test)]
    pub fn stabilization_hold(&self) -> u8 {
        self.shared.stabilization_hold.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn pending_depth_config(&self) -> Option<DepthConfig> {
        *self
            .shared
            .pending_depth_config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct DoneGuard(Arc<(Mutex<bool>, Condvar)>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        let (lock, condvar) = &*self.0;
        let mut done = lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *done = true;
        condvar.notify_all();
    }
}

pub struct FrameGuard {
    shared: Arc<Shared>,
}

impl Drop for FrameGuard {
    fn drop(&mut self) {
        self.shared
            .enabled_subscribers
            .fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct PreviewGuard {
    shared: Arc<Shared>,
}

impl Drop for PreviewGuard {
    fn drop(&mut self) {
        self.shared
            .preview_subscribers
            .fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlignMode {
    InputAlignTo,
    DepthAlignCamA,
}

struct BuildFailure {
    message: String,
    alignment_rejected: bool,
}

impl BuildFailure {
    fn new(message: String) -> Self {
        Self {
            message,
            alignment_rejected: false,
        }
    }
}

struct SessionParts {
    device: Option<Device>,
    pipeline: Option<Pipeline>,
    host_q: Option<MessageQueue>,
    preview_q: Option<OutputQueue>,
    config_q: Option<InputQueue>,
    stereo_node: Option<StereoDepthNode>,
    node_diag: Option<Arc<Mutex<NodeDiagnostics>>>,
    outputs: Vec<Output>,
    inputs: Vec<Input>,
    nodes: Vec<Node>,
}

struct ActiveSession {
    device: Device,
    pipeline: Pipeline,
    host_q: MessageQueue,
    preview_q: OutputQueue,
    config_q: InputQueue,
    stereo_node: StereoDepthNode,
    node_diag: Arc<Mutex<NodeDiagnostics>>,
    outputs: Vec<Output>,
    inputs: Vec<Input>,
    nodes: Vec<Node>,
}

impl ActiveSession {
    fn teardown(self) {
        let ActiveSession {
            device,
            pipeline,
            host_q,
            preview_q,
            config_q,
            stereo_node,
            node_diag,
            outputs,
            inputs,
            nodes,
        } = self;
        if let Err(error) = pipeline.stop() {
            eprintln!("pipeline stop error: {error}");
        }
        drop(config_q);
        drop(host_q);
        drop(preview_q);
        drop(stereo_node);
        drop(node_diag);
        drop(outputs);
        drop(inputs);
        drop(nodes);
        drop(pipeline);
        if let Err(error) = device.close() {
            eprintln!("device close error: {error}");
        }
        drop(device);
    }
}

impl SessionParts {
    fn new(device: Device) -> Self {
        Self {
            device: Some(device),
            pipeline: None,
            host_q: None,
            preview_q: None,
            config_q: None,
            stereo_node: None,
            node_diag: None,
            outputs: Vec::new(),
            inputs: Vec::new(),
            nodes: Vec::new(),
        }
    }

    fn teardown(mut self) {
        if let Some(pipeline) = self.pipeline.as_ref() {
            if let Err(error) = pipeline.stop() {
                eprintln!("pipeline stop error: {error}");
            }
        }
        drop(self.config_q.take());
        drop(self.host_q.take());
        drop(self.preview_q.take());
        drop(self.stereo_node.take());
        drop(self.node_diag.take());
        let outputs = std::mem::take(&mut self.outputs);
        drop(outputs);
        let inputs = std::mem::take(&mut self.inputs);
        drop(inputs);
        let nodes = std::mem::take(&mut self.nodes);
        drop(nodes);
        let pipeline = self.pipeline.take();
        drop(pipeline);
        if let Some(device) = self.device.take() {
            if let Err(error) = device.close() {
                eprintln!("device close error: {error}");
            }
            drop(device);
        }
    }

    fn into_active(mut self) -> ActiveSession {
        ActiveSession {
            device: self
                .device
                .take()
                .expect("session device present after build"),
            pipeline: self
                .pipeline
                .take()
                .expect("session pipeline present after build"),
            host_q: self.host_q.take().expect("host queue created"),
            preview_q: self.preview_q.take().expect("preview queue created"),
            config_q: self.config_q.take().expect("config queue created"),
            stereo_node: self.stereo_node.take().expect("stereo node present"),
            node_diag: self.node_diag.take().expect("node diagnostics present"),
            outputs: std::mem::take(&mut self.outputs),
            inputs: std::mem::take(&mut self.inputs),
            nodes: std::mem::take(&mut self.nodes),
        }
    }

    fn build(
        mut self,
        fps: f32,
        align: AlignMode,
        depth_config: DepthConfig,
        clock: Arc<Mutex<PacketClock>>,
        enabled_subscribers: Arc<AtomicUsize>,
        stabilization_hold: Arc<AtomicU8>,
    ) -> Result<Self, BuildFailure> {
        if let Err(failure) = self.build_inner(
            fps,
            align,
            depth_config,
            clock,
            enabled_subscribers,
            stabilization_hold,
        ) {
            self.teardown();
            return Err(failure);
        }
        let start = self
            .pipeline
            .as_ref()
            .expect("pipeline present before start")
            .start();
        if let Err(error) = start {
            let alignment_rejected = align == AlignMode::InputAlignTo;
            self.teardown();
            return Err(BuildFailure {
                message: format!("pipeline start: {error}"),
                alignment_rejected,
            });
        }
        Ok(self)
    }

    fn build_inner(
        &mut self,
        fps: f32,
        align: AlignMode,
        depth_config: DepthConfig,
        clock: Arc<Mutex<PacketClock>>,
        enabled_subscribers: Arc<AtomicUsize>,
        stabilization_hold: Arc<AtomicU8>,
    ) -> Result<(), BuildFailure> {
        let device = self.device.as_ref().expect("device present");
        let pipeline = Pipeline::new()
            .with_device(device)
            .build()
            .map_err(|e| BuildFailure::new(format!("pipeline: {e}")))?;
        self.pipeline = Some(pipeline.clone());

        let cam_a = pipeline
            .create_with::<CameraNode, _>(CameraBoardSocket::CamA)
            .map_err(|e| BuildFailure::new(format!("CAM_A camera: {e}")))?;
        self.nodes.push(cam_a.as_node().clone());
        let cam_b = pipeline
            .create_with::<CameraNode, _>(CameraBoardSocket::CamB)
            .map_err(|e| BuildFailure::new(format!("CAM_B camera: {e}")))?;
        self.nodes.push(cam_b.as_node().clone());
        let cam_c = pipeline
            .create_with::<CameraNode, _>(CameraBoardSocket::CamC)
            .map_err(|e| BuildFailure::new(format!("CAM_C camera: {e}")))?;
        self.nodes.push(cam_c.as_node().clone());

        let nv12 = cam_a
            .request_output(CameraOutputConfig {
                size: (SRC_W, SRC_H),
                frame_type: Some(ImageFrameType::NV12),
                resize_mode: ResizeMode::Stretch,
                fps: Some(fps),
                enable_undistortion: None,
            })
            .map_err(|e| BuildFailure::new(format!("CAM_A NV12 output: {e}")))?;
        self.outputs.push(nv12.clone());

        let cam_a_rgb = match align {
            AlignMode::InputAlignTo => {
                let output = cam_a
                    .request_output(CameraOutputConfig {
                        size: (SRC_W, SRC_H),
                        frame_type: Some(ImageFrameType::RGB888i),
                        resize_mode: ResizeMode::Stretch,
                        fps: Some(fps),
                        enable_undistortion: None,
                    })
                    .map_err(|e| BuildFailure::new(format!("CAM_A RGB888i output: {e}")))?;
                self.outputs.push(output.clone());
                Some(output)
            }
            AlignMode::DepthAlignCamA => None,
        };

        let left = cam_b
            .request_output(CameraOutputConfig {
                size: (640, 400),
                frame_type: Some(ImageFrameType::GRAY8),
                resize_mode: ResizeMode::Crop,
                fps: Some(fps),
                enable_undistortion: None,
            })
            .map_err(|e| BuildFailure::new(format!("CAM_B GRAY8 output: {e}")))?;
        self.outputs.push(left.clone());

        let right = cam_c
            .request_output(CameraOutputConfig {
                size: (640, 400),
                frame_type: Some(ImageFrameType::GRAY8),
                resize_mode: ResizeMode::Crop,
                fps: Some(fps),
                enable_undistortion: None,
            })
            .map_err(|e| BuildFailure::new(format!("CAM_C GRAY8 output: {e}")))?;
        self.outputs.push(right.clone());

        let stereo = pipeline
            .create::<StereoDepthNode>()
            .map_err(|e| BuildFailure::new(format!("StereoDepth: {e}")))?;
        stereo.set_default_profile_preset(StereoPresetMode::Default);
        stereo.set_extended_disparity(false);
        stereo
            .apply_base_config(depth_config.stereo_filter_config())
            .map_err(|e| BuildFailure::new(format!("stereo base config: {e}")))?;
        stereo.set_left_right_check(true);
        stereo.set_subpixel(true);
        stereo.set_output_size(SRC_W as i32, SRC_H as i32);
        stereo.set_output_keep_aspect_ratio(true);
        if align == AlignMode::DepthAlignCamA {
            stereo.set_depth_align(CameraBoardSocket::CamA);
        }
        self.nodes.push(stereo.as_node().clone());

        let left_input = stereo
            .left()
            .map_err(|e| BuildFailure::new(format!("stereo left input: {e}")))?;
        left.link(&left_input)
            .map_err(|e| BuildFailure::new(format!("stereo left link: {e}")))?;
        let right_input = stereo
            .right()
            .map_err(|e| BuildFailure::new(format!("stereo right input: {e}")))?;
        right
            .link(&right_input)
            .map_err(|e| BuildFailure::new(format!("stereo right link: {e}")))?;
        if let Some(rgb) = cam_a_rgb.as_ref() {
            rgb.link_to(stereo.as_node(), Some("inputAlignTo"))
                .map_err(|e| BuildFailure::new(format!("stereo inputAlignTo link: {e}")))?;
        }
        let depth_out = stereo
            .depth()
            .map_err(|e| BuildFailure::new(format!("stereo depth output: {e}")))?;
        self.outputs.push(depth_out.clone());

        let encoder = pipeline
            .create::<VideoEncoderNode>()
            .map_err(|e| BuildFailure::new(format!("VideoEncoder: {e}")))?;
        encoder
            .validate_nv12_size(SRC_W, SRC_H)
            .map_err(|e| BuildFailure::new(format!("encoder NV12 validation: {e}")))?;
        encoder.set_default_profile_preset(fps, VideoEncoderProfile::Mjpeg);
        encoder.set_quality(70);
        let encoder_input = encoder
            .input()
            .map_err(|e| BuildFailure::new(format!("encoder input: {e}")))?;
        nv12.link(&encoder_input)
            .map_err(|e| BuildFailure::new(format!("encoder NV12 link: {e}")))?;
        encoder_input
            .set_blocking(false)
            .map_err(|e| BuildFailure::new(format!("encoder input blocking: {e}")))?;
        encoder_input
            .set_max_size(1)
            .map_err(|e| BuildFailure::new(format!("encoder input max size: {e}")))?;
        self.inputs.push(encoder_input);
        self.nodes.push(encoder.as_node().clone());

        let spi_node = pipeline
            .create_node("dai::node::SPIOut")
            .map_err(|e| BuildFailure::new(format!("SPIOut node: {e}")))?;
        let spi = SPIOutNode::new(spi_node);
        spi.set_stream_name("spipreview")
            .map_err(|e| BuildFailure::new(format!("SPIOut stream name: {e}")))?;
        spi.set_bus_id(0)
            .map_err(|e| BuildFailure::new(format!("SPIOut bus id: {e}")))?;
        let spi_input = spi
            .input()
            .map_err(|e| BuildFailure::new(format!("SPIOut input: {e}")))?;
        spi_input
            .set_blocking(false)
            .map_err(|e| BuildFailure::new(format!("SPIOut input blocking: {e}")))?;
        spi_input
            .set_max_size(1)
            .map_err(|e| BuildFailure::new(format!("SPIOut input max size: {e}")))?;
        self.inputs.push(spi_input.clone());
        self.nodes.push(spi.as_node().clone());

        let bitstream = encoder
            .bitstream()
            .map_err(|e| BuildFailure::new(format!("encoder bitstream output: {e}")))?;
        self.outputs.push(bitstream.clone());
        bitstream
            .link(&spi_input)
            .map_err(|e| BuildFailure::new(format!("SPIOut bitstream link: {e}")))?;

        let manip = pipeline
            .create::<ImageManipNode>()
            .map_err(|e| BuildFailure::new(format!("ImageManip: {e}")))?;
        manip.set_num_frames_pool(4);
        manip.set_max_output_frame_size((GRID_W * GRID_H * 3) as i32);
        {
            let mut cfg = manip
                .initial_config()
                .map_err(|e| BuildFailure::new(format!("ImageManip initial config: {e}")))?;
            cfg.try_clear_ops()
                .map_err(|e| BuildFailure::new(format!("ImageManip clear ops: {e}")))?
                .try_set_output_size(GRID_W, GRID_H, ImageManipResizeMode::Stretch)
                .map_err(|e| BuildFailure::new(format!("ImageManip output size: {e}")))?
                .try_set_frame_type(ImageFrameType::RGB888i)
                .map_err(|e| BuildFailure::new(format!("ImageManip frame type: {e}")))?;
            cfg.set_colormap(Colormap::None);
        }
        let manip_input = manip
            .inputImage()
            .map_err(|e| BuildFailure::new(format!("ImageManip input: {e}")))?;
        nv12.link(&manip_input)
            .map_err(|e| BuildFailure::new(format!("ImageManip NV12 link: {e}")))?;
        manip_input
            .set_blocking(false)
            .map_err(|e| BuildFailure::new(format!("ImageManip input blocking: {e}")))?;
        manip_input
            .set_max_size(1)
            .map_err(|e| BuildFailure::new(format!("ImageManip input max size: {e}")))?;
        self.inputs.push(manip_input);
        let manip_out = manip
            .out()
            .map_err(|e| BuildFailure::new(format!("ImageManip output: {e}")))?;
        self.outputs.push(manip_out.clone());
        self.nodes.push(manip.as_node().clone());

        let node_diag = Arc::new(Mutex::new(NodeDiagnostics::default()));
        let host_node = pipeline
            .create_host_node(WireframeHostNode::new(
                clock,
                enabled_subscribers,
                stabilization_hold,
                Arc::clone(&node_diag),
            ))
            .map_err(|e| BuildFailure::new(format!("host node: {e}")))?;
        let host_depth_input = host_node
            .input("depth")
            .map_err(|e| BuildFailure::new(format!("host node depth input: {e}")))?;
        host_depth_input
            .set_blocking(false)
            .map_err(|e| BuildFailure::new(format!("host node depth input blocking: {e}")))?;
        host_depth_input
            .set_max_size(1)
            .map_err(|e| BuildFailure::new(format!("host node depth input max size: {e}")))?;
        depth_out
            .link(&host_depth_input)
            .map_err(|e| BuildFailure::new(format!("host node depth link: {e}")))?;
        self.inputs.push(host_depth_input);
        let host_rgb_input = host_node
            .input("rgb")
            .map_err(|e| BuildFailure::new(format!("host node rgb input: {e}")))?;
        host_rgb_input
            .set_blocking(false)
            .map_err(|e| BuildFailure::new(format!("host node rgb input blocking: {e}")))?;
        host_rgb_input
            .set_max_size(1)
            .map_err(|e| BuildFailure::new(format!("host node rgb input max size: {e}")))?;
        manip_out
            .link(&host_rgb_input)
            .map_err(|e| BuildFailure::new(format!("host node rgb link: {e}")))?;
        self.inputs.push(host_rgb_input);
        let host_out = host_node
            .out()
            .map_err(|e| BuildFailure::new(format!("host node output: {e}")))?;
        let host_q = host_out
            .create_message_queue(4, false)
            .map_err(|e| BuildFailure::new(format!("host queue: {e}")))?;
        self.outputs.push(host_out);
        self.nodes.push(host_node.as_node().clone());
        self.host_q = Some(host_q);
        self.node_diag = Some(node_diag);

        let preview_q = bitstream
            .create_queue(4, false)
            .map_err(|e| BuildFailure::new(format!("preview queue: {e}")))?;
        self.preview_q = Some(preview_q);

        let config_input = stereo
            .as_node()
            .input("inputConfig")
            .map_err(|e| BuildFailure::new(format!("stereo inputConfig: {e}")))?;
        config_input
            .set_blocking(false)
            .map_err(|e| BuildFailure::new(format!("stereo inputConfig blocking: {e}")))?;
        let config_q = config_input
            .create_input_queue(4, false)
            .map_err(|e| BuildFailure::new(format!("stereo config queue: {e}")))?;
        self.inputs.push(config_input);
        self.config_q = Some(config_q);
        self.stereo_node = Some(stereo);

        Ok(())
    }
}

enum Abort {
    Stopped,
    Reconnect,
    Error(String),
}

fn close_device(device: Device) {
    if let Err(error) = device.close() {
        eprintln!("device close error: {error}");
    }
    drop(device);
}

fn socket_label(socket: CameraBoardSocket) -> Option<&'static str> {
    match socket {
        CameraBoardSocket::CamA => Some("CAM_A"),
        CameraBoardSocket::CamB => Some("CAM_B"),
        CameraBoardSocket::CamC => Some("CAM_C"),
        CameraBoardSocket::CamD => Some("CAM_D"),
        CameraBoardSocket::CamE => Some("CAM_E"),
        CameraBoardSocket::CamF => Some("CAM_F"),
        CameraBoardSocket::CamG => Some("CAM_G"),
        CameraBoardSocket::CamH => Some("CAM_H"),
        CameraBoardSocket::CamI => Some("CAM_I"),
        CameraBoardSocket::CamJ => Some("CAM_J"),
        CameraBoardSocket::Auto => None,
    }
}

fn device_metadata(device: &Device) -> Result<DeviceMeta, String> {
    let platform = device
        .platform()
        .map_err(|e| format!("device platform: {e}"))?;
    let platform_name = match platform {
        DevicePlatform::Rvc2 => "RVC2",
        DevicePlatform::Rvc3 => {
            return Err("unsupported device platform RVC3; expected RVC2".to_string());
        }
        DevicePlatform::Rvc4 => {
            return Err("unsupported device platform RVC4; expected RVC2".to_string());
        }
    };

    let sockets = device
        .connected_cameras()
        .map_err(|e| format!("connected cameras: {e}"))?;
    let mut cameras = Vec::with_capacity(sockets.len());
    for socket in sockets {
        let label = socket_label(socket)
            .ok_or_else(|| format!("unrecognized camera socket {socket}"))?;
        cameras.push(label.to_string());
    }
    for required in ["CAM_A", "CAM_B", "CAM_C"] {
        if !cameras.iter().any(|camera| camera == required) {
            return Err(format!(
                "missing required camera {required}; connected cameras: {}",
                cameras.join(", ")
            ));
        }
    }

    let info = device.info().map_err(|e| format!("device info: {e}"))?;
    let name = info.name().to_string();
    let mxid = info.device_id().to_string();
    let usb = device
        .usb_speed_name()
        .map_err(|e| format!("device USB speed: {e}"))?;
    let depthai = depthai::build_version();

    let calibration = device
        .read_calibration()
        .map_err(|e| format!("device calibration: {e}"))?;
    let k = calibration
        .intrinsics(CameraBoardSocket::CamA, SRC_W as i32, SRC_H as i32)
        .map_err(|e| format!("CAM_A intrinsics: {e}"))?;
    let intrinsics = Intrinsics {
        fx: k.fx(),
        fy: k.fy(),
        cx: k.cx(),
        cy: k.cy(),
    };

    Ok(DeviceMeta {
        name,
        mxid,
        platform: platform_name.to_string(),
        usb,
        depthai,
        cameras,
        intrinsics,
    })
}

fn open_verified_device(shared: &Shared) -> Result<(Device, DeviceMeta), Abort> {
    let device = Device::new().map_err(|e| Abort::Error(format!("device open: {e}")))?;
    if shared.stop.load(Ordering::SeqCst) {
        close_device(device);
        return Err(Abort::Stopped);
    }
    if shared.reconnect.load(Ordering::SeqCst) {
        close_device(device);
        return Err(Abort::Reconnect);
    }
    let meta = match device_metadata(&device) {
        Ok(meta) => meta,
        Err(message) => {
            close_device(device);
            return Err(Abort::Error(message));
        }
    };
    if shared.stop.load(Ordering::SeqCst) {
        close_device(device);
        return Err(Abort::Stopped);
    }
    if shared.reconnect.load(Ordering::SeqCst) {
        close_device(device);
        return Err(Abort::Reconnect);
    }
    Ok((device, meta))
}

fn check_after_blocking(
    shared: &Shared,
    session: ActiveSession,
) -> Result<ActiveSession, Abort> {
    if shared.stop.load(Ordering::SeqCst) {
        session.teardown();
        return Err(Abort::Stopped);
    }
    if shared.reconnect.load(Ordering::SeqCst) {
        session.teardown();
        return Err(Abort::Reconnect);
    }
    Ok(session)
}

fn attempt_session(
    shared: &Shared,
    fps: f32,
    clock: &Arc<Mutex<PacketClock>>,
) -> Result<(ActiveSession, DeviceMeta), Abort> {
    let depth_config = shared.current_depth_config();
    let (device, meta) = open_verified_device(shared)?;
    match SessionParts::new(device).build(
        fps,
        AlignMode::InputAlignTo,
        depth_config,
        Arc::clone(clock),
        shared.enabled_subscribers.clone(),
        shared.stabilization_hold.clone(),
    ) {
        Ok(parts) => {
            let session = check_after_blocking(shared, parts.into_active())?;
            Ok((session, meta))
        }
        Err(failure) => {
            if shared.stop.load(Ordering::SeqCst) {
                return Err(Abort::Stopped);
            }
            if shared.reconnect.load(Ordering::SeqCst) {
                return Err(Abort::Reconnect);
            }
            if failure.alignment_rejected {
                eprintln!(
                    "inputAlignTo was rejected at pipeline start; retrying once with CAM_A depth_align"
                );
                let (device, meta) = open_verified_device(shared)?;
                match SessionParts::new(device).build(
                    fps,
                    AlignMode::DepthAlignCamA,
                    depth_config,
                    Arc::clone(clock),
                    shared.enabled_subscribers.clone(),
                    shared.stabilization_hold.clone(),
                ) {
                    Ok(parts) => {
                        let session = check_after_blocking(shared, parts.into_active())?;
                        Ok((session, meta))
                    }
                    Err(fallback_failure) => Err(Abort::Error(fallback_failure.message)),
                }
            } else {
                Err(Abort::Error(failure.message))
            }
        }
    }
}

enum LoopOutcome {
    Stopped,
    Reconnect,
    Error(String),
}

fn drain_queue(queue: &OutputQueue) -> Result<(Option<ImageFrame>, u64), String> {
    let mut newest = None;
    let mut replaced = 0_u64;
    loop {
        match queue.try_next().map_err(|e| format!("queue poll: {e}"))? {
            Some(frame) => {
                if newest.is_some() {
                    replaced += 1;
                }
                newest = Some(frame);
            }
            None => break,
        }
    }
    Ok((newest, replaced))
}

fn drain_host_queue(queue: &MessageQueue) -> Result<Option<Datatype>, String> {
    let mut newest = None;
    loop {
        match queue.try_get().map_err(|e| format!("host queue poll: {e}"))? {
            Some(message) => newest = Some(message),
            None => break,
        }
    }
    Ok(newest)
}

fn prune_timestamps(timestamps: &mut VecDeque<Instant>, now: Instant) {
    let cutoff = now - Duration::from_secs(1);
    while timestamps.front().is_some_and(|stamp| *stamp < cutoff) {
        timestamps.pop_front();
    }
}

struct FrameErrorLog {
    last_log: Option<Instant>,
}

impl FrameErrorLog {
    fn new() -> Self {
        Self { last_log: None }
    }

    fn log_if_due(&mut self, message: &str, now: Instant) {
        let due = self
            .last_log
            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1));
        if due {
            self.last_log = Some(now);
            eprintln!("frame error: {message}");
        }
    }
}

fn apply_depth_config(session: &ActiveSession, config: DepthConfig) {
    if let Err(error) = session
        .stereo_node
        .send_config(&session.config_q, config.stereo_filter_config())
    {
        eprintln!("depth config send error: {error}");
        return;
    }
    println!(
        "depth config: confidence={} median={} speckle={} temporal_enabled={} persistency={} temporal_alpha={} temporal_delta={} spatial_enabled={} hole_filling_radius={} spatial_alpha={} spatial_delta={} spatial_iterations={}",
        config.confidence,
        config.median.as_str(),
        config.speckle,
        config.temporal.enabled,
        config.temporal.persistency.as_str(),
        config.temporal.alpha,
        config.temporal.delta,
        config.spatial.enabled,
        config.spatial.hole_filling_radius,
        config.spatial.alpha,
        config.spatial.delta,
        config.spatial.num_iterations
    );
}

fn run_loop(
    shared: &Shared,
    session: &ActiveSession,
    frames_sent: &mut u64,
    timestamps: &mut VecDeque<Instant>,
) -> LoopOutcome {
    apply_depth_config(session, shared.current_depth_config());
    let mut frame_error_log = FrameErrorLog::new();
    let mut last_reported_fps: Option<f64> = None;
    let mut reported_frame_error: Option<String> = None;
    let mut watchdog_anchor: Option<Instant> = None;

    loop {
        if shared.stop.load(Ordering::SeqCst) {
            return LoopOutcome::Stopped;
        }
        if shared.reconnect.swap(false, Ordering::SeqCst) {
            return LoopOutcome::Reconnect;
        }

        if let Some(config) = shared.take_pending_depth_config() {
            apply_depth_config(session, config);
        }

        let newest_host = match drain_host_queue(&session.host_q) {
            Ok(value) => value,
            Err(message) => return LoopOutcome::Error(message),
        };
        let (new_preview, _) = match drain_queue(&session.preview_q) {
            Ok(value) => value,
            Err(message) => return LoopOutcome::Error(message),
        };

        if let Some(frame) = new_preview.as_ref() {
            if shared.preview_subscribers.load(Ordering::SeqCst) > 0 {
                match frame.as_bytes() {
                    Ok(bytes) => {
                        let _ = shared.preview_tx.send(Bytes::copy_from_slice(bytes));
                    }
                    Err(error) => eprintln!("preview bytes error: {error}"),
                }
            }
        }

        let enabled = shared.enabled_subscribers.load(Ordering::SeqCst) > 0;
        if enabled {
            if watchdog_anchor.is_none() {
                watchdog_anchor = Some(Instant::now());
            }
        } else {
            watchdog_anchor = None;
        }

        if enabled {
            if let Some(message) = newest_host {
                let now = Instant::now();
                prune_timestamps(timestamps, now);
                let result = match message.as_buffer() {
                    Ok(Some(buffer)) => buffer
                        .to_vec()
                        .map_err(|error| format!("host buffer copy: {error}")),
                    Ok(None) => Err("host queue: non-buffer message".to_string()),
                    Err(error) => Err(format!("host queue buffer: {error}")),
                };
                match result {
                    Ok(packet) => {
                        let bytes = Bytes::from(packet);
                        let _ = shared.frames_tx.send(bytes);
                        *frames_sent += 1;
                        timestamps.push_back(now);
                        prune_timestamps(timestamps, now);
                        let fps_after = timestamps.len() as f64;
                        shared.update_frame_success(*frames_sent, fps_after);
                        last_reported_fps = Some(fps_after);
                        reported_frame_error = None;
                        watchdog_anchor = Some(now);
                    }
                    Err(message) => {
                        let fps_before = timestamps.len() as f64;
                        frame_error_log.log_if_due(&message, now);
                        shared.update_frame_error(message.clone(), fps_before);
                        last_reported_fps = Some(fps_before);
                        reported_frame_error = Some(message);
                        watchdog_anchor = Some(now);
                    }
                }
            }
        }

        let diagnostics_error = {
            let diagnostics = session
                .node_diag
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            diagnostics.last_error.clone()
        };
        let diagnostics_present = diagnostics_error.is_some();
        if let Some(message) = diagnostics_error {
            let now = Instant::now();
            frame_error_log.log_if_due(&message, now);
            if reported_frame_error.as_deref() != Some(message.as_str()) {
                let fps_now = timestamps.len() as f64;
                shared.update_frame_error(message.clone(), fps_now);
                last_reported_fps = Some(fps_now);
                reported_frame_error = Some(message);
            }
        }

        if enabled && !diagnostics_present {
            let now = Instant::now();
            if let Some(anchor) = watchdog_anchor {
                if now.duration_since(anchor) >= Duration::from_secs(2) {
                    let message =
                        "no synchronized depth/RGB frames from host node for 2s".to_string();
                    frame_error_log.log_if_due(&message, now);
                    if reported_frame_error.as_deref() != Some(message.as_str()) {
                        let fps_now = timestamps.len() as f64;
                        shared.update_frame_error(message.clone(), fps_now);
                        last_reported_fps = Some(fps_now);
                        reported_frame_error = Some(message);
                    }
                }
            }
        }

        let now = Instant::now();
        prune_timestamps(timestamps, now);
        let fps_now = timestamps.len() as f64;
        if last_reported_fps != Some(fps_now) {
            shared.update_fps(fps_now);
            last_reported_fps = Some(fps_now);
        }

        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wait_before_retry(shared: &Shared) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if shared.stop.load(Ordering::SeqCst) || shared.reconnect.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if shared.reconnect.load(Ordering::SeqCst) {
        shared.reconnect.store(false, Ordering::SeqCst);
        shared.mark_reconnecting();
    }
}

fn capture_thread_main(shared: Arc<Shared>, fps: f32) {
    let mut frames_sent: u64 = 0;
    let mut timestamps: VecDeque<Instant> = VecDeque::new();
    let clock = Arc::new(Mutex::new(PacketClock::new()));

    'outer: while !shared.stop.load(Ordering::SeqCst) {
        shared.reconnect.store(false, Ordering::SeqCst);
        match attempt_session(&shared, fps, &clock) {
            Ok((session, meta)) => {
                let connect_name = meta.name.clone();
                let connect_mxid = meta.mxid.clone();
                shared.mark_running(&meta);
                println!("Connected: {connect_name} | RVC2 | {connect_mxid}");
                println!("grid {GRID_W}x{GRID_H} stride {GRID_STRIDE}");
                println!("SPIOut: spipreview bus 0");

                let outcome =
                    run_loop(&shared, &session, &mut frames_sent, &mut timestamps);
                session.teardown();
                match outcome {
                    LoopOutcome::Stopped => break 'outer,
                    LoopOutcome::Reconnect => {
                        shared.mark_reconnecting();
                        println!("reconnect requested");
                        continue 'outer;
                    }
                    LoopOutcome::Error(message) => {
                        shared.mark_error(&message);
                        eprintln!("device error: {message}");
                        wait_before_retry(&shared);
                        if shared.stop.load(Ordering::SeqCst) {
                            break 'outer;
                        }
                        continue 'outer;
                    }
                }
            }
            Err(Abort::Stopped) => break 'outer,
            Err(Abort::Reconnect) => {
                shared.mark_reconnecting();
                println!("reconnect requested");
                continue 'outer;
            }
            Err(Abort::Error(message)) => {
                shared.mark_error(&message);
                eprintln!("device error: {message}");
                wait_before_retry(&shared);
                if shared.stop.load(Ordering::SeqCst) {
                    break 'outer;
                }
                continue 'outer;
            }
        }
    }
    shared.mark_stopped();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn apply(
        current: DepthConfig,
        confidence: Option<serde_json::Value>,
        median: Option<serde_json::Value>,
        speckle: Option<serde_json::Value>,
    ) -> DepthConfig {
        DepthConfigUpdate {
            confidence,
            median,
            speckle,
            ..Default::default()
        }
        .apply(current)
    }

    fn apply_nested(
        current: DepthConfig,
        temporal: Option<serde_json::Value>,
        spatial: Option<serde_json::Value>,
    ) -> DepthConfig {
        DepthConfigUpdate {
            temporal,
            spatial,
            ..Default::default()
        }
        .apply(current)
    }

    #[test]
    fn median_filter_raw_values_and_names_round_trip() {
        let cases = [
            (MedianFilter::Off, 0, "MEDIAN_OFF"),
            (MedianFilter::Kernel3x3, 3, "KERNEL_3x3"),
            (MedianFilter::Kernel5x5, 5, "KERNEL_5x5"),
            (MedianFilter::Kernel7x7, 7, "KERNEL_7x7"),
        ];
        for (median, raw, name) in cases {
            assert_eq!(median.raw(), raw);
            assert_eq!(median.as_str(), name);
            assert_eq!(MedianFilter::from_name(name), Some(median));
        }
        assert_eq!(MedianFilter::from_name("bogus"), None);
        assert_eq!(MedianFilter::from_name("KERNEL_3X3"), None);
    }

    #[test]
    fn temporal_persistency_raw_values_and_names_round_trip() {
        let cases = [
            (TemporalPersistency::PersistencyOff, 0, "PERSISTENCY_OFF"),
            (TemporalPersistency::Valid8OutOf8, 1, "VALID_8_OUT_OF_8"),
            (TemporalPersistency::Valid2InLast3, 2, "VALID_2_IN_LAST_3"),
            (TemporalPersistency::Valid2InLast4, 3, "VALID_2_IN_LAST_4"),
            (TemporalPersistency::Valid2OutOf8, 4, "VALID_2_OUT_OF_8"),
            (TemporalPersistency::Valid1InLast2, 5, "VALID_1_IN_LAST_2"),
            (TemporalPersistency::Valid1InLast5, 6, "VALID_1_IN_LAST_5"),
            (TemporalPersistency::Valid1InLast8, 7, "VALID_1_IN_LAST_8"),
        ];
        for (mode, raw, name) in cases {
            assert_eq!(mode.raw(), raw);
            assert_eq!(mode.as_str(), name);
            assert_eq!(TemporalPersistency::from_name(name), Some(mode));
        }
        assert_eq!(
            TemporalPersistency::from_name("PERSISTENCY_INDEFINITELY"),
            None
        );
        assert_eq!(TemporalPersistency::default(), TemporalPersistency::Valid2InLast4);
    }

    #[test]
    fn depth_config_default_serialization_and_stereo_filter_config() {
        let config = DepthConfig::default();
        assert_eq!(
            serde_json::to_value(config).unwrap(),
            json!({
                "confidence": 200,
                "median": "KERNEL_7x7",
                "speckle": true,
                "temporal": {
                    "enabled": true,
                    "persistency": "VALID_2_IN_LAST_4",
                    "alpha": 0.4,
                    "delta": 0,
                },
                "spatial": {
                    "enabled": false,
                    "hole_filling_radius": 2,
                    "alpha": 0.5,
                    "delta": 0,
                    "num_iterations": 1,
                },
            })
        );
        let filters = config.stereo_filter_config();
        assert_eq!(filters.confidence, 200);
        assert_eq!(filters.median, 7);
        assert!(filters.speckle);
        assert!(filters.temporal_enabled);
        assert_eq!(filters.temporal_persistency, 3);
        assert_eq!(filters.temporal_alpha, 0.4);
        assert_eq!(filters.temporal_delta, 0);
        assert!(!filters.spatial_enabled);
        assert_eq!(filters.spatial_hole_filling_radius, 2);
        assert_eq!(filters.spatial_alpha, 0.5);
        assert_eq!(filters.spatial_delta, 0);
        assert_eq!(filters.spatial_num_iterations, 1);
    }

    #[test]
    fn depth_config_update_nested_normalization_table() {
        let current = DepthConfig {
            confidence: 200,
            median: MedianFilter::Off,
            speckle: false,
            temporal: TemporalConfig {
                enabled: false,
                persistency: TemporalPersistency::Valid1InLast8,
                alpha: 0.65,
                delta: 12,
            },
            spatial: SpatialConfig {
                enabled: true,
                hole_filling_radius: 4,
                alpha: 0.7,
                delta: 8,
                num_iterations: 3,
            },
        };

        // Omitted nested objects preserve the current values.
        assert_eq!(apply_nested(current, None, None), current);
        assert_eq!(
            apply_nested(current, Some(json!(null)), Some(json!(null))),
            current
        );

        // Partial nested objects preserve omitted/null nested fields.
        assert_eq!(
            apply_nested(
                current,
                Some(json!({"alpha": 0.25, "persistency": null, "enabled": null})),
                None
            ),
            DepthConfig {
                temporal: TemporalConfig {
                    enabled: false,
                    persistency: TemporalPersistency::Valid1InLast8,
                    alpha: 0.25,
                    delta: 12,
                },
                ..current
            }
        );
        assert_eq!(
            apply_nested(
                current,
                None,
                Some(json!({"hole_filling_radius": null, "num_iterations": 5}))
            ),
            DepthConfig {
                spatial: SpatialConfig {
                    hole_filling_radius: 4,
                    num_iterations: 5,
                    ..current.spatial
                },
                ..current
            }
        );

        // Supplied non-object nested values replace that sub-object with defaults.
        assert_eq!(
            apply_nested(current, Some(json!("nope")), Some(json!([1, 2]))),
            DepthConfig {
                temporal: TemporalConfig::default(),
                spatial: SpatialConfig::default(),
                ..current
            }
        );

        // Malformed nested values normalize to their documented defaults.
        let temporal_defaults = DepthConfig {
            temporal: TemporalConfig::default(),
            ..current
        };
        assert_eq!(
            apply_nested(
                current,
                Some(json!({
                    "enabled": "yes",
                    "persistency": "PERSISTENCY_INDEFINITELY",
                    "alpha": "0.4",
                    "delta": true
                })),
                None
            ),
            temporal_defaults
        );
        let retained_iterations = current.spatial.num_iterations;
        assert_eq!(
            apply_nested(
                current,
                None,
                Some(json!({
                    "enabled": 1,
                    "hole_filling_radius": "2",
                    "alpha": false,
                    "delta": "bad",
                    "num_iterations": null
                }))
            ),
            DepthConfig {
                spatial: SpatialConfig {
                    num_iterations: retained_iterations,
                    ..SpatialConfig::default()
                },
                ..current
            }
        );
    }

    #[test]
    fn depth_config_update_normalization_table() {
        let current = DepthConfig {
            confidence: 120,
            median: MedianFilter::Off,
            speckle: true,
            ..Default::default()
        };

        // Missing fields preserve the current configuration.
        assert_eq!(apply(current, None, None, None), current);
        // JSON null also preserves the current configuration.
        assert_eq!(
            apply(current, Some(json!(null)), Some(json!(null)), Some(json!(null))),
            current
        );

        // Confidence: finite numbers are truncated toward zero and clamped.
        assert_eq!(
            apply(current, Some(json!(42.9)), None, None).confidence,
            42
        );
        assert_eq!(
            apply(current, Some(json!(-0.9)), None, None).confidence,
            0
        );
        assert_eq!(
            apply(current, Some(json!(-5)), None, None).confidence,
            0
        );
        assert_eq!(
            apply(current, Some(json!(999)), None, None).confidence,
            255
        );
        // Non-numeric and non-finite confidence falls back to the default 200.
        for bad in [
            json!("120"),
            json!(true),
            json!([120]),
            json!({"value": 120}),
        ] {
            assert_eq!(
                apply(current, Some(bad.clone()), None, None).confidence,
                200,
                "confidence value {bad}"
            );
        }

        // Median: exact names only; anything else falls back to KERNEL_7x7.
        for (name, expected) in [
            ("MEDIAN_OFF", MedianFilter::Off),
            ("KERNEL_3x3", MedianFilter::Kernel3x3),
            ("KERNEL_5x5", MedianFilter::Kernel5x5),
            ("KERNEL_7x7", MedianFilter::Kernel7x7),
        ] {
            assert_eq!(
                apply(current, None, Some(json!(name)), None).median,
                expected
            );
        }
        for bad in [json!("bogus"), json!(3), json!(true), json!(["KERNEL_3x3"])] {
            assert_eq!(
                apply(current, None, Some(bad.clone()), None).median,
                MedianFilter::Kernel7x7,
                "median value {bad}"
            );
        }

        // Speckle: JSON bool only; anything else falls back to true.
        assert!(apply(current, None, None, Some(json!(true))).speckle);
        assert!(!apply(current, None, None, Some(json!(false))).speckle);
        for bad in [json!("true"), json!(1), json!(null)] {
            let expected = if bad.is_null() { current.speckle } else { true };
            assert_eq!(
                apply(current, None, None, Some(bad.clone())).speckle,
                expected,
                "speckle value {bad}"
            );
        }

        // Updating one field preserves the others.
        assert_eq!(
            apply(current, Some(json!(200)), None, None),
            DepthConfig {
                confidence: 200,
                median: MedianFilter::Off,
                speckle: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn set_depth_config_updates_status_and_pending_without_device() {
        let capture = CaptureHandle::mock();
        assert_eq!(capture.current_depth_config(), DepthConfig::default());

        let updated = capture.set_depth_config(DepthConfigUpdate {
            confidence: Some(json!(120)),
            median: Some(json!("KERNEL_3x3")),
            speckle: Some(json!(true)),
            ..Default::default()
        });
        let expected = DepthConfig {
            confidence: 120,
            median: MedianFilter::Kernel3x3,
            speckle: true,
            ..Default::default()
        };
        assert_eq!(updated, expected);
        assert_eq!(capture.current_depth_config(), expected);
        assert_eq!(capture.health().depth_config, expected);
        assert_eq!(capture.pending_depth_config(), Some(expected));
        assert_eq!(capture.health().state, "starting");

        // Latest pending config wins without a device.
        let second = capture.set_depth_config(DepthConfigUpdate {
            confidence: Some(json!(255)),
            median: Some(json!("MEDIAN_OFF")),
            speckle: Some(json!(false)),
            ..Default::default()
        });
        let second_expected = DepthConfig {
            confidence: 255,
            median: MedianFilter::Off,
            speckle: false,
            ..Default::default()
        };
        assert_eq!(second, second_expected);
        assert_eq!(capture.pending_depth_config(), Some(second_expected));
        assert_eq!(capture.health().depth_config, second_expected);
    }

    #[test]
    fn stabilization_config_update_normalization_table() {
        let current = StabilizationConfig { validity_hold: 4 };
        let apply = |value: Option<serde_json::Value>| {
            StabilizationConfigUpdate { validity_hold: value }
                .apply(current)
                .validity_hold
        };

        // Missing and null keep the current value.
        assert_eq!(apply(None), 4);
        assert_eq!(apply(Some(json!(null))), 4);

        // Finite numbers round to the nearest integer and clamp to 0..=5.
        assert_eq!(apply(Some(json!(0))), 0);
        assert_eq!(apply(Some(json!(5))), 5);
        assert_eq!(apply(Some(json!(9))), 5);
        assert_eq!(apply(Some(json!(-2))), 0);
        assert_eq!(apply(Some(json!(2.4))), 2);
        assert_eq!(apply(Some(json!(2.5))), 3);
        assert_eq!(apply(Some(json!(2.6))), 3);
        assert_eq!(apply(Some(json!(-0.4))), 0);
        assert_eq!(apply(Some(json!(7.2))), 5);

        // Malformed non-number values normalize to the default 2.
        for bad in [
            json!("3"),
            json!(true),
            json!([3]),
            json!({"validity_hold": 3}),
        ] {
            assert_eq!(apply(Some(bad.clone())), 2, "validity_hold value {bad}");
        }
        assert_eq!(StabilizationConfig::default().validity_hold, 2);
    }

    #[test]
    fn set_stabilization_config_updates_health_hello_and_atomic() {
        let capture = CaptureHandle::mock();
        let default = json!({"validity_hold": 2});
        assert_eq!(
            serde_json::to_value(capture.health().stabilization).unwrap(),
            default
        );
        assert_eq!(capture.stabilization_hold(), 2);
        let hello = capture.hello();
        assert_eq!(hello["protocol"], 2);
        assert_eq!(hello["stabilization"], default);

        let updated = capture.set_stabilization_config(StabilizationConfigUpdate {
            validity_hold: Some(json!(4)),
        });
        assert_eq!(updated.validity_hold, 4);
        assert_eq!(capture.stabilization_hold(), 4);
        assert_eq!(
            serde_json::to_value(capture.health().stabilization).unwrap(),
            json!({"validity_hold": 4})
        );
        assert_eq!(capture.hello()["stabilization"]["validity_hold"], 4);
        assert_eq!(capture.health().state, "starting");

        let normalized = capture.set_stabilization_config(StabilizationConfigUpdate {
            validity_hold: Some(json!("bogus")),
        });
        assert_eq!(normalized.validity_hold, 2);
        assert_eq!(capture.stabilization_hold(), 2);

        let kept = capture.set_stabilization_config(StabilizationConfigUpdate {
            validity_hold: Some(json!(null)),
        });
        assert_eq!(kept.validity_hold, 2);
    }
}
