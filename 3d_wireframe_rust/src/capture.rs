//! DepthAI v3.12 capture graph and latest-wins frame service.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use depthai::camera::{CameraNode, CameraOutputConfig, ImageFrame, OutputQueue};
use depthai::common::{CameraBoardSocket, ImageFrameType, ResizeMode};
use depthai::output::{Input, Output};
use depthai::pipeline::Node;
use depthai::{
    Colormap, Device, DevicePlatform, ImageManipNode, ImageManipResizeMode, InputQueue, Pipeline,
    SPIOutNode, StereoDepthNode, StereoPresetMode, VideoEncoderNode, VideoEncoderProfile,
};
use serde::Serialize;
use tokio::sync::broadcast;

use crate::packet::{
    FrameView, GRID_H, GRID_W, PacketMeta, SRC_H, SRC_W, encode_packet,
};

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
pub struct DepthConfig {
    pub confidence: u8,
    pub median: MedianFilter,
    pub speckle: bool,
}

impl Default for DepthConfig {
    fn default() -> Self {
        Self {
            confidence: 200,
            median: MedianFilter::Kernel7x7,
            speckle: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DepthConfigUpdate {
    pub confidence: Option<serde_json::Value>,
    pub median: Option<serde_json::Value>,
    pub speckle: Option<serde_json::Value>,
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
            Some(value) => value.as_bool().unwrap_or(false),
        };
        DepthConfig {
            confidence,
            median,
            speckle,
        }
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
    enabled_subscribers: AtomicUsize,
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
        Self {
            status: RwLock::new(status),
            stop: AtomicBool::new(false),
            reconnect: AtomicBool::new(false),
            enabled_subscribers: AtomicUsize::new(0),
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
            protocol: 1,
            status: &status,
        })
        .unwrap_or_else(|_| serde_json::json!({"type": "hello", "protocol": 1}))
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
    depth_q: Option<OutputQueue>,
    rgb_q: Option<OutputQueue>,
    preview_q: Option<OutputQueue>,
    config_q: Option<InputQueue>,
    stereo_node: Option<StereoDepthNode>,
    outputs: Vec<Output>,
    inputs: Vec<Input>,
    nodes: Vec<Node>,
}

struct ActiveSession {
    device: Device,
    pipeline: Pipeline,
    depth_q: OutputQueue,
    rgb_q: OutputQueue,
    preview_q: OutputQueue,
    config_q: InputQueue,
    stereo_node: StereoDepthNode,
    outputs: Vec<Output>,
    inputs: Vec<Input>,
    nodes: Vec<Node>,
}

impl ActiveSession {
    fn teardown(self) {
        let ActiveSession {
            device,
            pipeline,
            depth_q,
            rgb_q,
            preview_q,
            config_q,
            stereo_node,
            outputs,
            inputs,
            nodes,
        } = self;
        if let Err(error) = pipeline.stop() {
            eprintln!("pipeline stop error: {error}");
        }
        drop(config_q);
        drop(depth_q);
        drop(rgb_q);
        drop(preview_q);
        drop(stereo_node);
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
            depth_q: None,
            rgb_q: None,
            preview_q: None,
            config_q: None,
            stereo_node: None,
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
        drop(self.depth_q.take());
        drop(self.rgb_q.take());
        drop(self.preview_q.take());
        drop(self.stereo_node.take());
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
            depth_q: self.depth_q.take().expect("depth queue created"),
            rgb_q: self.rgb_q.take().expect("rgb queue created"),
            preview_q: self.preview_q.take().expect("preview queue created"),
            config_q: self.config_q.take().expect("config queue created"),
            stereo_node: self.stereo_node.take().expect("stereo node present"),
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
    ) -> Result<Self, BuildFailure> {
        if let Err(failure) = self.build_inner(fps, align, depth_config) {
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
            .apply_base_config(
                depth_config.confidence as i32,
                depth_config.median.raw(),
                depth_config.speckle,
            )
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

        let depth_q = depth_out
            .create_queue(4, false)
            .map_err(|e| BuildFailure::new(format!("depth queue: {e}")))?;
        self.depth_q = Some(depth_q);
        let rgb_q = manip_out
            .create_queue(4, false)
            .map_err(|e| BuildFailure::new(format!("rgb queue: {e}")))?;
        self.rgb_q = Some(rgb_q);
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

fn attempt_session(shared: &Shared, fps: f32) -> Result<(ActiveSession, DeviceMeta), Abort> {
    let depth_config = shared.current_depth_config();
    let (device, meta) = open_verified_device(shared)?;
    match SessionParts::new(device).build(fps, AlignMode::InputAlignTo, depth_config) {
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
                match SessionParts::new(device).build(fps, AlignMode::DepthAlignCamA, depth_config) {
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

struct NewestFrames {
    depth: Option<ImageFrame>,
    rgb: Option<ImageFrame>,
    depth_fresh: bool,
    rgb_fresh: bool,
    depth_dropped: u64,
    rgb_dropped: u64,
}

impl NewestFrames {
    fn new() -> Self {
        Self {
            depth: None,
            rgb: None,
            depth_fresh: false,
            rgb_fresh: false,
            depth_dropped: 0,
            rgb_dropped: 0,
        }
    }

    fn ingest_depth(&mut self, frame: Option<ImageFrame>, replaced: u64, enabled: bool) {
        if enabled {
            self.depth_dropped += replaced;
        }
        if let Some(frame) = frame {
            if enabled && self.depth_fresh && self.depth.is_some() {
                self.depth_dropped += 1;
            }
            self.depth = Some(frame);
            self.depth_fresh = true;
        }
    }

    fn ingest_rgb(&mut self, frame: Option<ImageFrame>, replaced: u64, enabled: bool) {
        if enabled {
            self.rgb_dropped += replaced;
        }
        if let Some(frame) = frame {
            if enabled && self.rgb_fresh && self.rgb.is_some() {
                self.rgb_dropped += 1;
            }
            self.rgb = Some(frame);
            self.rgb_fresh = true;
        }
    }

    fn clear(&mut self) {
        self.depth = None;
        self.rgb = None;
        self.depth_fresh = false;
        self.rgb_fresh = false;
        self.depth_dropped = 0;
        self.rgb_dropped = 0;
    }
}

fn prune_timestamps(timestamps: &mut VecDeque<Instant>, now: Instant) {
    let cutoff = now - Duration::from_secs(1);
    while timestamps.front().is_some_and(|stamp| *stamp < cutoff) {
        timestamps.pop_front();
    }
}

fn encode_from_frames(
    meta: PacketMeta,
    depth: &ImageFrame,
    rgb: &ImageFrame,
) -> Result<Vec<u8>, String> {
    if depth.format() != Some(ImageFrameType::RAW16)
        || depth.width() != SRC_W
        || depth.height() != SRC_H
    {
        return Err(format!(
            "depth: observed {}; expected {SRC_W}x{SRC_H} RAW16",
            depth.describe()
        ));
    }
    if rgb.format() != Some(ImageFrameType::RGB888i)
        || rgb.width() != GRID_W
        || rgb.height() != GRID_H
    {
        return Err(format!(
            "rgb: observed {}; expected {GRID_W}x{GRID_H} RGB888i",
            rgb.describe()
        ));
    }
    let depth_bytes = depth
        .as_bytes()
        .map_err(|e| format!("depth bytes: {e}"))?;
    let depth_stride = depth.stride().map_err(|e| format!("depth stride: {e}"))? as usize;
    let rgb_bytes = rgb.as_bytes().map_err(|e| format!("rgb bytes: {e}"))?;
    let rgb_stride = rgb.stride().map_err(|e| format!("rgb stride: {e}"))? as usize;

    encode_packet(
        meta,
        FrameView {
            data: depth_bytes,
            width: depth.width(),
            height: depth.height(),
            stride_bytes: depth_stride,
        },
        FrameView {
            data: rgb_bytes,
            width: rgb.width(),
            height: rgb.height(),
            stride_bytes: rgb_stride,
        },
    )
    .map_err(|e| e.to_string())
}

fn apply_depth_config(session: &ActiveSession, config: DepthConfig) {
    if let Err(error) = session.stereo_node.send_config(
        &session.config_q,
        config.confidence as i32,
        config.median.raw(),
        config.speckle,
    ) {
        eprintln!("depth config send error: {error}");
    }
    println!(
        "depth config: confidence={} median={} speckle={}",
        config.confidence,
        config.median.as_str(),
        config.speckle
    );
}

fn run_loop(
    shared: &Shared,
    session: &ActiveSession,
    seq: &mut u64,
    frames_sent: &mut u64,
    timestamps: &mut VecDeque<Instant>,
    newest: &mut NewestFrames,
) -> LoopOutcome {
    let started = Instant::now();
    apply_depth_config(session, shared.current_depth_config());
    let mut last_frame_error_log: Option<Instant> = None;
    let mut last_reported_fps: Option<f64> = None;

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

        let (new_depth, depth_replaced) = match drain_queue(&session.depth_q) {
            Ok(value) => value,
            Err(message) => return LoopOutcome::Error(message),
        };
        let (new_rgb, rgb_replaced) = match drain_queue(&session.rgb_q) {
            Ok(value) => value,
            Err(message) => return LoopOutcome::Error(message),
        };
        let (new_preview, _) = match drain_queue(&session.preview_q) {
            Ok(value) => value,
            Err(message) => return LoopOutcome::Error(message),
        };

        let enabled = shared.enabled_subscribers.load(Ordering::SeqCst) > 0;
        newest.ingest_depth(new_depth, depth_replaced, enabled);
        newest.ingest_rgb(new_rgb, rgb_replaced, enabled);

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

        if enabled && newest.depth_fresh && newest.rgb_fresh {
            if let (Some(depth_frame), Some(rgb_frame)) =
                (newest.depth.as_ref(), newest.rgb.as_ref())
            {
                let now = Instant::now();
                prune_timestamps(timestamps, now);
                let fps_before = timestamps.len() as f64;
                let meta = PacketMeta {
                    seq: *seq,
                    t_ms: started.elapsed().as_millis() as u64,
                    fps: fps_before,
                    dropped: newest.depth_dropped + newest.rgb_dropped,
                };
                match encode_from_frames(meta, depth_frame, rgb_frame) {
                    Ok(packet) => {
                        let bytes = Bytes::from(packet);
                        let _ = shared.frames_tx.send(bytes);
                        *frames_sent += 1;
                        *seq += 1;
                        timestamps.push_back(now);
                        prune_timestamps(timestamps, now);
                        let fps_after = timestamps.len() as f64;
                        shared.update_frame_success(*frames_sent, fps_after);
                        last_reported_fps = Some(fps_after);
                    }
                    Err(message) => {
                        let now = Instant::now();
                        let should_log = last_frame_error_log
                            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1));
                        if should_log {
                            last_frame_error_log = Some(now);
                            eprintln!("frame error: {message}");
                        }
                        shared.update_frame_error(message, fps_before);
                        last_reported_fps = Some(fps_before);
                    }
                }
            }
            newest.depth_fresh = false;
            newest.rgb_fresh = false;
            newest.depth_dropped = 0;
            newest.rgb_dropped = 0;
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
    let mut seq: u64 = 0;
    let mut frames_sent: u64 = 0;
    let mut timestamps: VecDeque<Instant> = VecDeque::new();

    'outer: while !shared.stop.load(Ordering::SeqCst) {
        shared.reconnect.store(false, Ordering::SeqCst);
        match attempt_session(&shared, fps) {
            Ok((session, meta)) => {
                let connect_name = meta.name.clone();
                let connect_mxid = meta.mxid.clone();
                shared.mark_running(&meta);
                println!("Connected: {connect_name} | RVC2 | {connect_mxid}");
                println!("grid {GRID_W}x{GRID_H} stride {GRID_STRIDE}");
                println!("SPIOut: spipreview bus 0");

                let mut newest = NewestFrames::new();
                let outcome = run_loop(
                    &shared,
                    &session,
                    &mut seq,
                    &mut frames_sent,
                    &mut timestamps,
                    &mut newest,
                );
                session.teardown();
                newest.clear();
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
    fn depth_config_update_normalization_table() {
        let current = DepthConfig {
            confidence: 120,
            median: MedianFilter::Off,
            speckle: true,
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

        // Speckle: JSON bool only; anything else falls back to false.
        assert!(apply(current, None, None, Some(json!(true))).speckle);
        assert!(!apply(current, None, None, Some(json!(false))).speckle);
        for bad in [json!("true"), json!(1), json!(null)] {
            let expected = if bad.is_null() { current.speckle } else { false };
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
        });
        let expected = DepthConfig {
            confidence: 120,
            median: MedianFilter::Kernel3x3,
            speckle: true,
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
        });
        let second_expected = DepthConfig {
            confidence: 255,
            median: MedianFilter::Off,
            speckle: false,
        };
        assert_eq!(second, second_expected);
        assert_eq!(capture.pending_depth_config(), Some(second_expected));
        assert_eq!(capture.health().depth_config, second_expected);
    }
}
