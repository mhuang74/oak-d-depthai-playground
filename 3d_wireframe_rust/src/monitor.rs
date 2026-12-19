//! Read-only host bridge for the ESP32 `W3S1` UART summaries.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::io::unix::AsyncFd;
use tokio::sync::Notify;

const MAX_LINE_BYTES: usize = 4096;
const STALE_AFTER: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SummaryState {
    Idle,
    Streaming,
    Stalled,
}

impl SummaryState {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "IDLE" => Some(Self::Idle),
            "STREAMING" => Some(Self::Streaming),
            "STALLED" => Some(Self::Stalled),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Streaming => "streaming",
            Self::Stalled => "stalled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Summary {
    uptime_ms: u64,
    state: SummaryState,
    frames: u64,
    fps_x10: u32,
    last_ms: Option<u64>,
    bytes: u64,
    last_bytes: u32,
    min_bytes: u32,
    max_bytes: u32,
    timeouts: u64,
    crc_errors: u64,
    protocol_errors: u64,
    incomplete: u64,
    size_errors: u64,
    bad_magic: u64,
    magic: String,
}

#[derive(Default)]
struct LineParser {
    buf: Vec<u8>,
    discarding: bool,
}

impl LineParser {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(MAX_LINE_BYTES),
            discarding: false,
        }
    }

    /// Feed raw bytes; returns complete lines plus the number of overflow discards.
    fn feed(&mut self, bytes: &[u8]) -> (Vec<String>, u64) {
        let mut lines = Vec::new();
        let mut overflows = 0_u64;
        for &byte in bytes {
            if self.discarding {
                if byte == b'\n' {
                    self.discarding = false;
                }
                continue;
            }
            if byte == b'\n' {
                let mut raw = std::mem::replace(&mut self.buf, Vec::with_capacity(MAX_LINE_BYTES));
                if raw.last() == Some(&b'\r') {
                    raw.pop();
                }
                lines.push(String::from_utf8_lossy(&raw).into_owned());
            } else if self.buf.len() >= MAX_LINE_BYTES {
                self.buf.clear();
                self.discarding = true;
                overflows += 1;
            } else {
                self.buf.push(byte);
            }
        }
        (lines, overflows)
    }
}

fn strict_u64(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u64>().ok()
}

fn strict_u32(value: &str) -> Option<u32> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<u32>().ok()
}

fn valid_magic(value: &str, allow_dashes: bool) -> bool {
    if allow_dashes && value == "----" {
        return true;
    }
    value.len() == 4
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

fn parse_w3s1(payload: &str) -> Option<Summary> {
    let rest = payload.strip_prefix("W3S1 ")?;
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    const KEYS: [&str; 16] = [
        "uptime_ms",
        "state",
        "frames",
        "fps_x10",
        "last_ms",
        "bytes",
        "last_bytes",
        "min_bytes",
        "max_bytes",
        "timeouts",
        "crc_errors",
        "protocol_errors",
        "incomplete",
        "size_errors",
        "bad_magic",
        "magic",
    ];
    if tokens.len() != KEYS.len() {
        return None;
    }
    let mut values = [""; 16];
    for ((token, key), slot) in tokens.iter().zip(KEYS).zip(values.iter_mut()) {
        let (found_key, value) = token.split_once('=')?;
        if found_key != key {
            return None;
        }
        *slot = value;
    }
    Some(Summary {
        uptime_ms: strict_u64(values[0])?,
        state: SummaryState::parse(values[1])?,
        frames: strict_u64(values[2])?,
        fps_x10: strict_u32(values[3])?,
        last_ms: if values[4] == "NA" {
            None
        } else {
            Some(strict_u64(values[4])?)
        },
        bytes: strict_u64(values[5])?,
        last_bytes: strict_u32(values[6])?,
        min_bytes: strict_u32(values[7])?,
        max_bytes: strict_u32(values[8])?,
        timeouts: strict_u64(values[9])?,
        crc_errors: strict_u64(values[10])?,
        protocol_errors: strict_u64(values[11])?,
        incomplete: strict_u64(values[12])?,
        size_errors: strict_u64(values[13])?,
        bad_magic: strict_u64(values[14])?,
        magic: {
            if !valid_magic(values[15], true) {
                return None;
            }
            values[15].to_string()
        },
    })
}

fn parse_w3f1(payload: &str) -> bool {
    let Some(rest) = payload.strip_prefix("W3F1 ") else {
        return false;
    };
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() != 3 {
        return false;
    }
    let Some((seq_key, seq_value)) = tokens[0].split_once('=') else {
        return false;
    };
    let Some((bytes_key, bytes_value)) = tokens[1].split_once('=') else {
        return false;
    };
    let Some((magic_key, magic_value)) = tokens[2].split_once('=') else {
        return false;
    };
    if seq_key != "seq" || bytes_key != "bytes" || magic_key != "magic" {
        return false;
    }
    if strict_u64(seq_value) != Some(1) {
        return false;
    }
    if strict_u64(bytes_value).is_none() {
        return false;
    }
    valid_magic(magic_value, true)
}

fn find_record(line: &str) -> Option<(bool, usize)> {
    let summary = line.find("W3S1 ").map(|idx| (true, idx));
    let first_frame = line.find("W3F1 ").map(|idx| (false, idx));
    match (summary, first_frame) {
        (Some(a), Some(b)) => {
            if a.1 <= b.1 {
                Some(a)
            } else {
                Some(b)
            }
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

struct MonitorData {
    parse_errors: u64,
    summary: Option<Summary>,
    last_valid_at: Option<Instant>,
}

struct MonitorInner {
    parser: Mutex<LineParser>,
    data: Mutex<MonitorData>,
    read_failed: AtomicBool,
    stopping: AtomicBool,
    stop_notify: Notify,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    #[cfg(test)]
    test_offset_ms: AtomicU64,
}

impl MonitorInner {
    fn new() -> Self {
        Self {
            parser: Mutex::new(LineParser::new()),
            data: Mutex::new(MonitorData {
                parse_errors: 0,
                summary: None,
                last_valid_at: None,
            }),
            read_failed: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            stop_notify: Notify::new(),
            task: Mutex::new(None),
            #[cfg(test)]
            test_offset_ms: AtomicU64::new(0),
        }
    }

    fn now(&self) -> Instant {
        #[cfg(test)]
        {
            Instant::now()
                + Duration::from_millis(self.test_offset_ms.load(Ordering::SeqCst))
        }
        #[cfg(not(test))]
        {
            Instant::now()
        }
    }

    fn record_parse_error(&self, count: u64) {
        if count == 0 {
            return;
        }
        let mut data = self
            .data
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        data.parse_errors = data.parse_errors.saturating_add(count);
    }

    fn ingest_bytes(&self, bytes: &[u8]) {
        let (lines, overflows) = {
            let mut parser = self
                .parser
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            parser.feed(bytes)
        };
        self.record_parse_error(overflows);
        for line in lines {
            self.handle_line(&line);
        }
    }

    fn handle_line(&self, line: &str) {
        let Some((is_summary, index)) = find_record(line) else {
            return;
        };
        let payload = line[index..].trim_end();
        if is_summary {
            match parse_w3s1(payload) {
                Some(summary) => {
                    let now = self.now();
                    {
                        let mut data = self
                            .data
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        data.summary = Some(summary);
                        data.last_valid_at = Some(now);
                    }
                    println!("ESP32 {payload}");
                }
                None => self.record_parse_error(1),
            }
        } else if parse_w3f1(payload) {
            println!("ESP32 {payload}");
        } else {
            self.record_parse_error(1);
        }
    }

    fn health(&self) -> Value {
        let now = self.now();
        let data = self
            .data
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let parse_errors = data.parse_errors;
        let Some(summary) = data.summary.as_ref() else {
            return json!({
                "state": "offline",
                "last_summary_ms": Value::Null,
                "parse_errors": parse_errors,
            });
        };
        let age_ms = data
            .last_valid_at
            .map(|stamp| now.saturating_duration_since(stamp).as_millis() as u64)
            .unwrap_or(0);
        let failed = self.read_failed.load(Ordering::SeqCst);
        let state = if failed || age_ms >= STALE_AFTER.as_millis() as u64 {
            "offline"
        } else {
            summary.state.as_str()
        };

        let mut map = Map::new();
        map.insert("state".to_string(), json!(state));
        map.insert("uptime_ms".to_string(), json!(summary.uptime_ms));
        map.insert("last_summary_ms".to_string(), json!(age_ms));
        map.insert("frames".to_string(), json!(summary.frames));
        map.insert("fps_x10".to_string(), json!(summary.fps_x10));
        map.insert(
            "fps".to_string(),
            json!(f64::from(summary.fps_x10) / 10.0),
        );
        map.insert("last_ms".to_string(), json!(summary.last_ms));
        map.insert("bytes".to_string(), json!(summary.bytes));
        map.insert("last_bytes".to_string(), json!(summary.last_bytes));
        map.insert("min_bytes".to_string(), json!(summary.min_bytes));
        map.insert("max_bytes".to_string(), json!(summary.max_bytes));
        map.insert("timeouts".to_string(), json!(summary.timeouts));
        map.insert("crc_errors".to_string(), json!(summary.crc_errors));
        map.insert(
            "protocol_errors".to_string(),
            json!(summary.protocol_errors),
        );
        map.insert("incomplete".to_string(), json!(summary.incomplete));
        map.insert("size_errors".to_string(), json!(summary.size_errors));
        map.insert("bad_magic".to_string(), json!(summary.bad_magic));
        map.insert("magic".to_string(), json!(summary.magic));
        map.insert("parse_errors".to_string(), json!(parse_errors));
        Value::Object(map)
    }
}

#[derive(Clone)]
pub struct Esp32Monitor {
    inner: Arc<MonitorInner>,
}

impl Esp32Monitor {
    pub fn open(path: impl AsRef<Path>) -> Self {
        let inner = Arc::new(MonitorInner::new());
        let path = path.as_ref();
        let file = match open_uart(path) {
            Ok(file) => file,
            Err(error) => {
                inner.read_failed.store(true, Ordering::SeqCst);
                eprintln!("ESP32 monitor offline: {}: {error}", path.display());
                return Self { inner };
            }
        };
        let runtime = match tokio::runtime::Handle::try_current() {
            Ok(runtime) => runtime,
            Err(error) => {
                inner.read_failed.store(true, Ordering::SeqCst);
                eprintln!("ESP32 monitor offline: no tokio runtime: {error}");
                drop(file);
                return Self { inner };
            }
        };
        let task_inner = Arc::clone(&inner);
        let handle = runtime.spawn(async move {
            run_reader(task_inner, file).await;
        });
        if let Ok(mut task) = inner.task.lock() {
            *task = Some(handle);
        }
        Self { inner }
    }

    pub fn disabled() -> Self {
        let inner = Arc::new(MonitorInner::new());
        inner.read_failed.store(true, Ordering::SeqCst);
        Self { inner }
    }

    pub fn health(&self) -> Value {
        self.inner.health()
    }

    pub async fn stop(&self) {
        self.inner.stopping.store(true, Ordering::SeqCst);
        self.inner.stop_notify.notify_waiters();
        let handle = self
            .inner
            .task
            .lock()
            .ok()
            .and_then(|mut task| task.take());
        if let Some(mut handle) = handle {
            if tokio::time::timeout(Duration::from_secs(2), &mut handle)
                .await
                .is_err()
            {
                handle.abort();
                let _ = handle.await;
            }
        }
    }

    #[cfg(test)]
    pub fn mock() -> Self {
        Self {
            inner: Arc::new(MonitorInner::new()),
        }
    }

    #[cfg(test)]
    pub fn feed_bytes(&self, bytes: &[u8]) {
        self.inner.ingest_bytes(bytes);
    }

    #[cfg(test)]
    pub fn advance_mock_time(&self, millis: u64) {
        self.inner
            .test_offset_ms
            .fetch_add(millis, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn mark_read_failed(&self) {
        self.inner.read_failed.store(true, Ordering::SeqCst);
    }
}

fn last_io_error() -> io::Error {
    io::Error::last_os_error()
}

fn open_uart(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
        .open(path)?;
    let fd = file.as_raw_fd();

    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
        return Err(last_io_error());
    }
    unsafe { libc::cfmakeraw(&mut termios) };
    termios.c_cflag &= !(libc::CSIZE | libc::PARENB | libc::CSTOPB | libc::CRTSCTS);
    termios.c_cflag |= libc::CS8 | libc::CLOCAL | libc::CREAD;
    termios.c_cflag &= !libc::HUPCL;
    termios.c_iflag &= !(libc::IXON | libc::IXOFF | libc::IXANY);
    termios.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ECHOE | libc::ECHOK | libc::ECHONL
        | libc::ISIG | libc::IEXTEN);
    termios.c_oflag &= !libc::OPOST;
    termios.c_cc[libc::VMIN] = 0;
    termios.c_cc[libc::VTIME] = 0;
    if unsafe { libc::cfsetispeed(&mut termios, libc::B115200) } != 0
        || unsafe { libc::cfsetospeed(&mut termios, libc::B115200) } != 0
    {
        return Err(last_io_error());
    }
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &termios) } != 0 {
        return Err(last_io_error());
    }

    let bits: libc::c_int = libc::TIOCM_DTR | libc::TIOCM_RTS;
    if unsafe { libc::ioctl(fd, libc::TIOCMBIC, &bits as *const libc::c_int) } != 0 {
        return Err(last_io_error());
    }
    unsafe {
        libc::ioctl(fd, libc::TIOCEXCL, 0);
    }
    Ok(file)
}

async fn run_reader(inner: Arc<MonitorInner>, file: File) {
    // SAFETY: `file` owns a valid open descriptor and remains owned by the AsyncFd
    // until it is dropped.
    let async_fd = match unsafe { AsyncFd::register(file) } {
        Ok(fd) => fd,
        Err(error) => {
            inner.read_failed.store(true, Ordering::SeqCst);
            eprintln!("ESP32 monitor offline: register fd: {error}");
            return;
        }
    };
    let mut buffer = [0_u8; 1024];
    loop {
        if inner.stopping.load(Ordering::SeqCst) {
            break;
        }
        tokio::select! {
            _ = inner.stop_notify.notified() => break,
            ready = async_fd.readable() => {
                let mut guard = match ready {
                    Ok(guard) => guard,
                    Err(error) => {
                        inner.read_failed.store(true, Ordering::SeqCst);
                        eprintln!("ESP32 monitor offline: readable: {error}");
                        break;
                    }
                };
                match guard.try_io(|fd| {
                    use std::io::Read;
                    let mut reader = fd.get_ref();
                    reader.read(&mut buffer)
                }) {
                    Ok(Ok(0)) => {
                        inner.read_failed.store(true, Ordering::SeqCst);
                        eprintln!("ESP32 monitor offline: UART hangup");
                        break;
                    }
                    Ok(Ok(count)) => inner.ingest_bytes(&buffer[..count]),
                    Ok(Err(error)) => {
                        inner.read_failed.store(true, Ordering::SeqCst);
                        eprintln!("ESP32 monitor offline: read: {error}");
                        break;
                    }
                    Err(_would_block) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "W3S1 uptime_ms=12345 state=STREAMING frames=42 fps_x10=153 last_ms=120 bytes=4800 last_bytes=120 min_bytes=90 max_bytes=140 timeouts=1 crc_errors=2 protocol_errors=3 incomplete=4 size_errors=5 bad_magic=6 magic=FFD8";

    #[test]
    fn fragments_and_coalesces_lines() {
        let monitor = Esp32Monitor::mock();
        let first = "W3S1 uptime_ms=1 state=IDLE frames=0 fps_x10=0 last_ms=NA bytes=0 last_bytes=0 min_bytes=0 max_bytes=0 timeouts=0 crc_errors=0 protocol_errors=0 incomplete=0 size_errors=0 bad_magic=0 magic=----\n";
        for chunk in SAMPLE.as_bytes().chunks(7) {
            monitor.feed_bytes(chunk);
        }
        let combined = format!("{first}{SAMPLE}\n");
        monitor.feed_bytes(combined.as_bytes());
        let health = monitor.health();
        assert_eq!(health["state"], "streaming");
        assert_eq!(health["frames"], 42);
        assert_eq!(health["uptime_ms"], 12345);
    }

    #[test]
    fn tolerates_esp_log_prefixes_and_ignores_unrelated_lines() {
        let monitor = Esp32Monitor::mock();
        monitor.feed_bytes(b"I (1234) esp32: booting\n");
        monitor
            .feed_bytes(format!("I (2234) oak3d: {SAMPLE}\r\n").as_bytes());
        let health = monitor.health();
        assert_eq!(health["state"], "streaming");
        assert_eq!(health["parse_errors"], 0);
        assert_eq!(health["magic"], "FFD8");
        assert_eq!(health["fps"], 15.3);
    }

    #[test]
    fn malformed_summaries_do_not_replace_last_valid_status() {
        let monitor = Esp32Monitor::mock();
        monitor.feed_bytes(format!("{SAMPLE}\n").as_bytes());
        let good = monitor.health();

        monitor.feed_bytes(
            b"W3S1 uptime_ms=999 state=STREAMING frames=abc fps_x10=10 last_ms=1 bytes=1 last_bytes=1 min_bytes=1 max_bytes=1 timeouts=0 crc_errors=0 protocol_errors=0 incomplete=0 size_errors=0 bad_magic=0 magic=FFD8\n",
        );
        monitor.feed_bytes(
            b"W3S1 uptime_ms=999 state=BOGUS frames=1 fps_x10=10 last_ms=1 bytes=1 last_bytes=1 min_bytes=1 max_bytes=1 timeouts=0 crc_errors=0 protocol_errors=0 incomplete=0 size_errors=0 bad_magic=0 magic=FFD8\n",
        );
        let after = monitor.health();
        assert_eq!(after["parse_errors"], 2);
        assert_eq!(after["uptime_ms"], good["uptime_ms"]);
        assert_eq!(after["frames"], good["frames"]);
        assert_eq!(after["state"], "streaming");
    }

    #[test]
    fn stale_timeout_marks_offline_and_retains_counters() {
        let monitor = Esp32Monitor::mock();
        monitor.feed_bytes(format!("{SAMPLE}\n").as_bytes());
        assert_eq!(monitor.health()["state"], "streaming");
        monitor.advance_mock_time(12_001);
        let stale = monitor.health();
        assert_eq!(stale["state"], "offline");
        assert_eq!(stale["frames"], 42);
        assert_eq!(stale["bytes"], 4800);
        assert!(stale["last_summary_ms"].as_u64().unwrap() >= 12_001);
    }

    #[test]
    fn health_before_contact_and_after_contact_schema() {
        let monitor = Esp32Monitor::mock();
        let before = monitor.health();
        let before_object = before.as_object().unwrap();
        assert_eq!(before_object.len(), 3);
        assert_eq!(before["state"], "offline");
        assert!(before["last_summary_ms"].is_null());
        assert_eq!(before["parse_errors"], 0);

        monitor.feed_bytes(format!("{SAMPLE}\n").as_bytes());
        let after = monitor.health();
        for key in [
            "state",
            "uptime_ms",
            "last_summary_ms",
            "frames",
            "fps_x10",
            "fps",
            "last_ms",
            "bytes",
            "last_bytes",
            "min_bytes",
            "max_bytes",
            "timeouts",
            "crc_errors",
            "protocol_errors",
            "incomplete",
            "size_errors",
            "bad_magic",
            "magic",
            "parse_errors",
        ] {
            assert!(after.get(key).is_some(), "missing {key}");
        }
        assert_eq!(after["fps"], 15.3);
        assert_eq!(after["last_ms"], 120);
        assert_eq!(after["magic"], "FFD8");
    }

    #[test]
    fn first_frame_record_is_proof_text_only() {
        let monitor = Esp32Monitor::mock();
        monitor.feed_bytes(b"W3F1 seq=1 bytes=1234 magic=FFD8\n");
        let health = monitor.health();
        assert_eq!(health.as_object().unwrap().len(), 3);
        assert_eq!(health["state"], "offline");
        assert_eq!(health["parse_errors"], 0);

        monitor.feed_bytes(b"W3F1 seq=2 bytes=1234 magic=FFD8\n");
        assert_eq!(monitor.health()["parse_errors"], 1);
    }

    #[test]
    fn overflow_is_bounded_and_recovers_at_next_line() {
        let monitor = Esp32Monitor::mock();
        let oversized = vec![b'x'; MAX_LINE_BYTES + 100];
        monitor.feed_bytes(&oversized);
        monitor.feed_bytes(b"\n");
        let after_overflow = monitor.health();
        assert_eq!(after_overflow["parse_errors"], 1);
        monitor.feed_bytes(format!("{SAMPLE}\n").as_bytes());
        let health = monitor.health();
        assert_eq!(health["parse_errors"], 1);
        assert_eq!(health["state"], "streaming");
    }

    #[test]
    fn read_failure_reports_offline_with_retained_counters() {
        let monitor = Esp32Monitor::mock();
        monitor.feed_bytes(format!("{SAMPLE}\n").as_bytes());
        monitor.mark_read_failed();
        let health = monitor.health();
        assert_eq!(health["state"], "offline");
        assert_eq!(health["frames"], 42);
    }

    #[test]
    fn crc_and_boundary_validation() {
        let monitor = Esp32Monitor::mock();
        monitor.feed_bytes(
            b"W3S1 uptime_ms=1 state=IDLE frames=0 fps_x10=0 last_ms=NA bytes=0 last_bytes=0 min_bytes=0 max_bytes=0 timeouts=0 crc_errors=0 protocol_errors=0 incomplete=0 size_errors=0 bad_magic=0 magic=ffd8\n",
        );
        assert_eq!(monitor.health()["parse_errors"], 1);
        monitor.feed_bytes(
            b"W3S1 uptime_ms=1 state=IDLE frames=0 fps_x10=4294967295 last_ms=NA bytes=0 last_bytes=0 min_bytes=0 max_bytes=0 timeouts=0 crc_errors=0 protocol_errors=0 incomplete=0 size_errors=0 bad_magic=0 magic=----\n",
        );
        let health = monitor.health();
        assert_eq!(health["parse_errors"], 1);
        assert_eq!(health["fps_x10"], 4_294_967_295_u32);
        assert_eq!(health["magic"], "----");
    }

    fn is_boot_or_reset_line(line: &str) -> bool {
        line.contains("rst:0x") || line.contains("ESP-ROM:esp32") || line.contains("boot:")
    }

    fn drain_uart(path: &Path, duration: Duration) -> io::Result<Vec<String>> {
        use std::io::Read;
        let mut file = open_uart(path)?;
        let mut parser = LineParser::new();
        let mut lines = Vec::new();
        let mut buffer = [0_u8; 512];
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline {
            match file.read(&mut buffer) {
                Ok(0) => std::thread::sleep(Duration::from_millis(10)),
                Ok(count) => {
                    let (new_lines, _) = parser.feed(&buffer[..count]);
                    lines.extend(new_lines);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        }
        Ok(lines)
    }

    fn collect_two_summaries(path: &Path, timeout: Duration) -> io::Result<(Vec<Summary>, Vec<String>)> {
        use std::io::Read;
        let mut file = open_uart(path)?;
        let mut parser = LineParser::new();
        let mut summaries = Vec::new();
        let mut other_lines = Vec::new();
        let mut buffer = [0_u8; 512];
        let deadline = Instant::now() + timeout;
        while summaries.len() < 2 && Instant::now() < deadline {
            match file.read(&mut buffer) {
                Ok(0) => std::thread::sleep(Duration::from_millis(10)),
                Ok(count) => {
                    let (new_lines, _) = parser.feed(&buffer[..count]);
                    for line in new_lines {
                        if let Some((true, index)) = find_record(&line) {
                            if let Some(summary) = parse_w3s1(line[index..].trim_end()) {
                                summaries.push(summary);
                                continue;
                            }
                        }
                        other_lines.push(line);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        }
        Ok((summaries, other_lines))
    }

    #[test]
    #[ignore = "requires the real ESP32 on /dev/ttyUSB0 and no running host pipeline"]
    fn esp32_uart_preflight() {
        let path = std::env::var("OAK3D_UART").unwrap_or_else(|_| "/dev/ttyUSB0".to_string());
        let path = Path::new(&path);
        let _drained = drain_uart(path, Duration::from_millis(500)).expect("drain UART");

        let (first, other_first) = collect_two_summaries(path, Duration::from_secs(15))
            .expect("first UART open");
        assert_eq!(first.len(), 2, "expected two W3S1 summaries on first open");
        assert!(
            !other_first.iter().any(|line| is_boot_or_reset_line(line)),
            "boot/reset line observed on first open: {other_first:?}"
        );
        std::thread::sleep(Duration::from_millis(200));

        let (second, other_second) = collect_two_summaries(path, Duration::from_secs(15))
            .expect("second UART open");
        assert_eq!(second.len(), 2, "expected two W3S1 summaries on second open");
        assert!(
            !other_second.iter().any(|line| is_boot_or_reset_line(line)),
            "boot/reset line observed on second open: {other_second:?}"
        );
        assert!(
            second[0].uptime_ms > first[1].uptime_ms,
            "uptime must increase across opens: first {:?} second {:?}",
            first.iter().map(|s| s.uptime_ms).collect::<Vec<_>>(),
            second.iter().map(|s| s.uptime_ms).collect::<Vec<_>>()
        );
    }
}
