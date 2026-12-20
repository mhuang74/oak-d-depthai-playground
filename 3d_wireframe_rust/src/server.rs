//! Axum routes: static page, health, MJPEG preview, and WebSocket packets.

use std::os::fd::AsRawFd;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::Value;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

use crate::capture::{
    CaptureHandle, DepthConfigUpdate, FrameGuard, PreviewGuard, StabilizationConfigUpdate,
};
use crate::monitor::Esp32Monitor;

const INDEX_HTML: &[u8] = include_bytes!("../static/index.html");
const APP_JS: &[u8] = include_bytes!("../static/app.js");
const STYLE_CSS: &[u8] = include_bytes!("../static/style.css");
const GEOM_WASM: &[u8] = include_bytes!("../static/geom.wasm");

const BUILD_COMMIT: &str = match option_env!("OAK3D_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};
const MULTIPART_BOUNDARY: &str = "frame";
const PING_INTERVAL: Duration = Duration::from_secs(30);

/// Requested `SO_SNDBUF` for accepted connections. Linux doubles it to 64 KiB,
/// keeping kernel queuing below one 72 KB W3D2 frame so stale frames are dropped
/// by the capacity-1 broadcast instead of draining seconds later.
pub const STREAM_SEND_BUFFER_BYTES: i32 = 32 * 1024;

pub fn tune_accepted_stream(stream: &mut tokio::net::TcpStream) {
    if let Err(error) = stream.set_nodelay(true) {
        eprintln!("socket TCP_NODELAY: {error}");
    }
    let value = STREAM_SEND_BUFFER_BYTES as libc::c_int;
    // SAFETY: `stream.as_raw_fd()` is a live socket fd for the call and `value`
    // is a valid `c_int` whose size is passed as `optlen`.
    let result = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            (&value as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if result != 0 {
        eprintln!("socket SO_SNDBUF: {}", std::io::Error::last_os_error());
    }
}

#[derive(Clone)]
struct AppState {
    capture: CaptureHandle,
    monitor: Esp32Monitor,
}

pub fn router(capture: CaptureHandle, monitor: Esp32Monitor) -> Router {
    let state = AppState { capture, monitor };
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/style.css", get(style_css))
        .route("/geom.wasm", get(geom_wasm))
        .route("/healthz", get(health))
        .route("/preview.mjpg", get(preview))
        .route(
            "/ws",
            get(ws_handler).route_layer(middleware::from_fn(origin_guard)),
        )
        .with_state(state)
}

fn static_response(content_type: &'static str, body: &'static [u8]) -> Response {
    let mut response = Response::new(Body::from(body));
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

async fn index() -> Response {
    static_response("text/html; charset=utf-8", INDEX_HTML)
}

async fn app_js() -> Response {
    static_response("text/javascript; charset=utf-8", APP_JS)
}

async fn style_css() -> Response {
    static_response("text/css; charset=utf-8", STYLE_CSS)
}

async fn geom_wasm() -> Response {
    static_response("application/wasm", GEOM_WASM)
}

fn build_info() -> Value {
    serde_json::json!({
        "commit": BUILD_COMMIT,
        "version": env!("CARGO_PKG_VERSION"),
    })
}

fn hello_payload(capture: &CaptureHandle) -> Value {
    let mut value = capture.hello();
    if let Value::Object(map) = &mut value {
        map.insert("build".to_string(), build_info());
    }
    value
}

async fn health(State(state): State<AppState>) -> Response {
    let mut value = state.capture.health_json();
    if let Value::Object(map) = &mut value {
        map.insert("esp32".to_string(), state.monitor.health());
        map.insert("build".to_string(), build_info());
    }
    let body = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
    let mut response = Response::new(Body::from(body));
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn preview(State(state): State<AppState>) -> Response {
    let capture = state.capture.clone();
    let stream = async_stream::stream! {
        let (_guard, mut rx): (PreviewGuard, broadcast::Receiver<Bytes>) =
            capture.subscribe_preview();
        loop {
            match rx.recv().await {
                Ok(jpeg) => {
                    let head = format!(
                        "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                        jpeg.len()
                    );
                    yield Ok::<Bytes, std::io::Error>(Bytes::from(head));
                    yield Ok(jpeg);
                    yield Ok(Bytes::from_static(b"\r\n"));
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    };
    let mut response = Response::new(Body::from_stream(stream));
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&format!(
            "multipart/x-mixed-replace; boundary={MULTIPART_BOUNDARY}"
        ))
        .expect("valid multipart content type"),
    );
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest
        .split(|character| character == '/' || character == '?' || character == '#')
        .next()
        .unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    let Some(host) = headers.get(HOST).and_then(|value| value.to_str().ok()) else {
        return false;
    };
    authority.eq_ignore_ascii_case(host)
}

async fn origin_guard(request: Request, next: Next) -> Response {
    if !origin_allowed(request.headers()) {
        return (StatusCode::FORBIDDEN, "forbidden origin\n").into_response();
    }
    next.run(request).await
}

async fn ws_handler(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state.capture))
}

fn handle_text(
    capture: &CaptureHandle,
    text: &str,
    guard: &mut Option<FrameGuard>,
    rx: &mut Option<broadcast::Receiver<Bytes>>,
) {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("ws: invalid JSON: {error}");
            return;
        }
    };
    let Some(object) = value.as_object() else {
        eprintln!("ws: non-object message");
        return;
    };
    match object.get("type").and_then(Value::as_str) {
        Some("enable") => match object.get("value").and_then(Value::as_bool) {
            Some(true) => {
                if guard.is_none() {
                    let (new_guard, receiver) = capture.subscribe_frames();
                    *guard = Some(new_guard);
                    *rx = Some(receiver);
                }
            }
            Some(false) => {
                rx.take();
                guard.take();
            }
            None => eprintln!("ws: enable requires a boolean value"),
        },
        Some("reconnect") => capture.request_reconnect(),
        Some("depth_config") => {
            let update = DepthConfigUpdate {
                confidence: object.get("confidence").filter(|value| !value.is_null()).cloned(),
                median: object.get("median").filter(|value| !value.is_null()).cloned(),
                speckle: object.get("speckle").filter(|value| !value.is_null()).cloned(),
                temporal: object.get("temporal").filter(|value| !value.is_null()).cloned(),
                spatial: object.get("spatial").filter(|value| !value.is_null()).cloned(),
            };
            capture.set_depth_config(update);
        }
        Some("stabilization_config") => {
            let update = StabilizationConfigUpdate {
                validity_hold: object.get("validity_hold").cloned(),
            };
            capture.set_stabilization_config(update);
        }
        Some(other) => eprintln!("ws: unknown command {other:?}"),
        None => eprintln!("ws: missing command type"),
    }
}

async fn recv_frames(rx: &mut Option<broadcast::Receiver<Bytes>>) -> Result<Bytes, RecvError> {
    match rx.as_mut() {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

enum SocketEvent {
    Socket(Option<Result<Message, axum::Error>>),
    Frame(Result<Bytes, RecvError>),
    Ping,
}

async fn handle_socket(mut socket: WebSocket, capture: CaptureHandle) {
    let hello = match serde_json::to_string(&hello_payload(&capture)) {
        Ok(text) => text,
        Err(_) => return,
    };
    if socket
        .send(Message::Text(hello.into()))
        .await
        .is_err()
    {
        return;
    }

    let mut guard: Option<FrameGuard> = None;
    let mut rx: Option<broadcast::Receiver<Bytes>> = None;
    let mut ping = tokio::time::interval_at(
        tokio::time::Instant::now() + PING_INTERVAL,
        PING_INTERVAL,
    );
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        let event = tokio::select! {
            message = socket.recv() => SocketEvent::Socket(message),
            frame = recv_frames(&mut rx) => SocketEvent::Frame(frame),
            _ = ping.tick() => SocketEvent::Ping,
        };
        match event {
            SocketEvent::Socket(None) => break,
            SocketEvent::Socket(Some(Err(_))) => break,
            SocketEvent::Socket(Some(Ok(message))) => match message {
                Message::Text(text) => {
                    handle_text(&capture, text.as_str(), &mut guard, &mut rx);
                }
                Message::Binary(_) => eprintln!("ws: ignoring binary input"),
                Message::Ping(payload) => {
                    if socket.send(Message::Pong(payload)).await.is_err() {
                        break;
                    }
                }
                Message::Pong(_) => {}
                Message::Close(_) => break,
            },
            SocketEvent::Frame(Ok(bytes)) => {
                if socket.send(Message::Binary(bytes)).await.is_err() {
                    break;
                }
            }
            SocketEvent::Frame(Err(RecvError::Lagged(_))) => {
                // The capacity-1 receiver skips ahead to the newest packet on the next recv.
            }
            SocketEvent::Frame(Err(RecvError::Closed)) => break,
            SocketEvent::Ping => {
                if socket
                    .send(Message::Ping(Bytes::new()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    }

    rx.take();
    guard.take();
    let _ = socket.send(Message::Close(None)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::time::Instant;

    use axum::http::HeaderValue as HttpHeaderValue;
    use axum::serve::ListenerExt;
    use futures_util::{SinkExt, StreamExt as _};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpSocket, TcpStream};
    use tokio::task::JoinHandle;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::Message as ClientMessage;
    use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

    use crate::capture::{DepthConfig, DeviceMeta, Intrinsics, MedianFilter};
    use crate::packet::{FrameView, PacketMeta, WireframeProcessor};

    type TestWs = WebSocketStream<MaybeTlsStream<TcpStream>>;

    async fn spawn_server(
        capture: CaptureHandle,
        monitor: Esp32Monitor,
    ) -> (SocketAddr, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("listener address");
        let listener = listener.tap_io(tune_accepted_stream);
        let app = router(capture, monitor);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (addr, task)
    }

    async fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if condition() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn parse_http_response(raw: &[u8]) -> (u16, HashMap<String, String>, Vec<u8>) {
        let split = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("http header terminator");
        let head = std::str::from_utf8(&raw[..split]).expect("utf8 headers");
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .expect("status line")
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse::<u16>()
            .expect("numeric status");
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        (status, headers, raw[split + 4..].to_vec())
    }

    async fn http_get(addr: SocketAddr, path: &str) -> (u16, HashMap<String, String>, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.expect("write");
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.expect("read");
        parse_http_response(&buf)
    }

    async fn connect_with_small_recv_window(addr: SocketAddr) -> TcpStream {
        let socket = TcpSocket::new_v4().expect("create tcp socket");
        socket
            .set_recv_buffer_size(32 * 1024)
            .expect("set SO_RCVBUF");
        socket.connect(addr).await.expect("connect")
    }

    async fn read_response_head(
        stream: &mut TcpStream,
    ) -> (u16, HashMap<String, String>, Vec<u8>) {
        let mut buf = Vec::new();
        let header_end = loop {
            if let Some(position) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                break position;
            }
            let mut chunk = [0_u8; 512];
            let count = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk))
                .await
                .expect("response timeout")
                .expect("response read");
            assert!(count > 0, "connection closed before response head");
            buf.extend_from_slice(&chunk[..count]);
        };
        let head = std::str::from_utf8(&buf[..header_end]).unwrap();
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut headers = HashMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
            }
        }
        (status, headers, buf[header_end + 4..].to_vec())
    }

    fn decode_chunked(raw: &mut Vec<u8>, decoded: &mut Vec<u8>) {
        loop {
            let Some(line_end) = raw.windows(2).position(|window| window == b"\r\n") else {
                return;
            };
            let line = std::str::from_utf8(&raw[..line_end]).unwrap();
            let size = usize::from_str_radix(line.split(';').next().unwrap().trim(), 16)
                .expect("chunk size");
            if size == 0 {
                return;
            }
            let body_start = line_end + 2;
            if raw.len() < body_start + size + 2 {
                return;
            }
            assert_eq!(&raw[body_start + size..body_start + size + 2], b"\r\n");
            decoded.extend_from_slice(&raw[body_start..body_start + size]);
            raw.drain(..body_start + size + 2);
        }
    }

    async fn read_chunked_step(
        stream: &mut TcpStream,
        raw: &mut Vec<u8>,
        decoded: &mut Vec<u8>,
        timeout: Duration,
    ) {
        let mut chunk = [0_u8; 8192];
        let count = tokio::time::timeout(timeout, stream.read(&mut chunk))
            .await
            .expect("body timeout")
            .expect("body read");
        assert!(count > 0, "connection closed before body completed");
        raw.extend_from_slice(&chunk[..count]);
        decode_chunked(raw, decoded);
    }

    fn decode_preview_frames(decoded: &mut Vec<u8>, frames: &mut Vec<Vec<u8>>) {
        loop {
            if !decoded.starts_with(b"--frame\r\n") {
                return;
            }
            let Some(head_end) = decoded.windows(4).position(|window| window == b"\r\n\r\n")
            else {
                return;
            };
            let head = std::str::from_utf8(&decoded[..head_end]).unwrap();
            let length = head
                .split("\r\n")
                .find_map(|line| line.strip_prefix("Content-Length:"))
                .map(|value| value.trim().parse::<usize>().expect("content length"))
                .expect("content-length header");
            let body_start = head_end + 4;
            if decoded.len() < body_start + length + 2 {
                return;
            }
            assert_eq!(&decoded[body_start + length..body_start + length + 2], b"\r\n");
            frames.push(decoded[body_start..body_start + length].to_vec());
            decoded.drain(..body_start + length + 2);
        }
    }

    async fn connect_ws(addr: SocketAddr, origin: Option<&str>) -> TestWs {
        let mut request = format!("ws://{addr}/ws")
            .into_client_request()
            .expect("ws request");
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("Origin", HttpHeaderValue::from_str(origin).unwrap());
        }
        let (socket, _) = connect_async(request).await.expect("ws connect");
        socket
    }

    async fn read_hello(socket: &mut TestWs) -> Value {
        let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .expect("hello timeout")
            .expect("hello missing")
            .expect("hello error");
        match message {
            ClientMessage::Text(text) => {
                serde_json::from_str(text.as_str()).expect("hello JSON")
            }
            other => panic!("unexpected hello frame: {other:?}"),
        }
    }

    async fn send_text(socket: &mut TestWs, text: &str) {
        socket
            .send(ClientMessage::Text(text.to_string().into()))
            .await
            .expect("send ws text");
    }

    async fn expect_binary(socket: &mut TestWs) -> Vec<u8> {
        let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .expect("binary timeout")
            .expect("socket closed")
            .expect("socket error");
        match message {
            ClientMessage::Binary(bytes) => bytes.to_vec(),
            ClientMessage::Text(text) => panic!("unexpected text frame: {}", text.as_str()),
            ClientMessage::Ping(_) | ClientMessage::Pong(_) => {
                Box::pin(expect_binary(socket)).await
            }
            other => panic!("unexpected ws frame: {other:?}"),
        }
    }

    async fn expect_no_binary(socket: &mut TestWs, wait: Duration) -> bool {
        match tokio::time::timeout(wait, socket.next()).await {
            Err(_) => true,
            Ok(Some(Ok(ClientMessage::Ping(_)))) | Ok(Some(Ok(ClientMessage::Pong(_)))) => {
                false
            }
            Ok(other) => panic!("unexpected ws frame while disabled: {other:?}"),
        }
    }

    async fn enable(socket: &mut TestWs, value: bool) {
        send_text(
            socket,
            &format!("{{\"type\":\"enable\",\"value\":{value}}}"),
        )
        .await;
    }

    #[tokio::test]
    async fn origin_rules_and_hello_protocol() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture, monitor).await;

        // Foreign origin: 403 with exact body.
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET /ws HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://evil.example\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        let mut chunk = [0_u8; 512];
        loop {
            match tokio::time::timeout(Duration::from_millis(500), stream.read(&mut chunk)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(count)) => {
                    response.extend_from_slice(&chunk[..count]);
                    if let Some(split) = response.windows(4).position(|w| w == b"\r\n\r\n") {
                        if response.len() >= split + 4 + "forbidden origin\n".len() {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
        let (status, _, body) = parse_http_response(&response);
        assert_eq!(status, 403);
        assert_eq!(body, b"forbidden origin\n");

        // The Origin guard runs before upgrade extraction: even a plain GET
        // with a foreign Origin is rejected with the same 403 body.
        let mut plain = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET /ws HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://evil.example\r\nConnection: close\r\n\r\n"
        );
        plain.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        let mut chunk = [0_u8; 512];
        loop {
            match tokio::time::timeout(Duration::from_millis(500), plain.read(&mut chunk)).await {
                Ok(Ok(0)) => break,
                Ok(Ok(count)) => response.extend_from_slice(&chunk[..count]),
                _ => break,
            }
        }
        let (status, _, body) = parse_http_response(&response);
        assert_eq!(status, 403);
        assert_eq!(body, b"forbidden origin\n");

        // Same origin: hello protocol 1.
        let mut same = connect_ws(addr, Some(&format!("http://{addr}"))).await;
        let hello = read_hello(&mut same).await;
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["protocol"], 2);
        assert_eq!(hello["build"]["commit"], env!("OAK3D_COMMIT"));
        assert_eq!(hello["stabilization"], serde_json::json!({"validity_hold": 2}));
        for (key, expected) in [
            ("confidence", serde_json::json!(200)),
            ("median", serde_json::json!("KERNEL_7x7")),
            ("speckle", serde_json::json!(true)),
            (
                "temporal",
                serde_json::json!({
                    "enabled": true,
                    "persistency": "VALID_2_IN_LAST_4",
                    "alpha": 0.4,
                    "delta": 0,
                }),
            ),
            (
                "spatial",
                serde_json::json!({
                    "enabled": false,
                    "hole_filling_radius": 2,
                    "alpha": 0.5,
                    "delta": 0,
                    "num_iterations": 1,
                }),
            ),
        ] {
            assert_eq!(hello["depth_config"][key], expected, "hello depth_config.{key}");
        }
        same.close(None).await.unwrap();

        // Missing origin is allowed.
        let mut missing = connect_ws(addr, None).await;
        let hello = read_hello(&mut missing).await;
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["protocol"], 2);
        missing.close(None).await.unwrap();

        server.abort();
    }

    #[tokio::test]
    async fn enabled_socket_receives_exact_packet_while_disabled_gets_none() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture.clone(), monitor).await;

        let mut enabled = connect_ws(addr, None).await;
        let mut disabled = connect_ws(addr, None).await;
        read_hello(&mut enabled).await;
        read_hello(&mut disabled).await;

        // Nothing is published before enable.
        capture.publish_frame(vec![9, 9, 9]);
        assert!(expect_no_binary(&mut enabled, Duration::from_millis(100)).await);

        enable(&mut enabled, true).await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().subscribers == 1
            })
            .await
        );

        let depth = vec![0_u8; 640 * 360 * 2];
        let rgb = vec![0x55_u8; 160 * 90 * 3];
        let packet = WireframeProcessor::new()
            .process(
                PacketMeta {
                    seq: 7,
                    t_ms: 123,
                    fps: 15.0,
                    dropped: 0,
                    sync_skew_us: 0,
                },
                2,
                FrameView {
                    data: &depth,
                    width: 640,
                    height: 360,
                    stride_bytes: 640 * 2,
                },
                FrameView {
                    data: &rgb,
                    width: 160,
                    height: 90,
                    stride_bytes: 160 * 3,
                },
            )
            .unwrap();
        assert_eq!(&packet[0..4], b"W3D2");

        capture.publish_frame(packet.clone());
        let received = expect_binary(&mut enabled).await;
        assert_eq!(received, packet);
        assert!(expect_no_binary(&mut disabled, Duration::from_millis(100)).await);
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().subscribers == 1
            })
            .await
        );

        enabled.close(None).await.unwrap();
        disabled.close(None).await.unwrap();
        assert!(
            wait_until(Duration::from_secs(2), || {
                capture.health().subscribers == 0
            })
            .await
        );
        server.abort();
    }

    #[tokio::test]
    async fn independent_enable_idempotence_and_cleanup() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture.clone(), monitor).await;

        let mut first = connect_ws(addr, None).await;
        let mut second = connect_ws(addr, None).await;
        read_hello(&mut first).await;
        read_hello(&mut second).await;

        enable(&mut first, true).await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().subscribers == 1
            })
            .await
        );
        enable(&mut first, true).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(capture.health().subscribers, 1);

        capture.publish_frame(vec![1, 2, 3]);
        assert_eq!(expect_binary(&mut first).await, vec![1, 2, 3]);
        assert!(expect_no_binary(&mut second, Duration::from_millis(100)).await);

        enable(&mut second, true).await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().subscribers == 2
            })
            .await
        );
        capture.publish_frame(vec![4, 5, 6]);
        assert_eq!(expect_binary(&mut first).await, vec![4, 5, 6]);
        assert_eq!(expect_binary(&mut second).await, vec![4, 5, 6]);

        enable(&mut first, false).await;
        enable(&mut first, false).await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().subscribers == 1
            })
            .await
        );
        capture.publish_frame(vec![7, 8, 9]);
        assert_eq!(expect_binary(&mut second).await, vec![7, 8, 9]);
        assert!(expect_no_binary(&mut first, Duration::from_millis(100)).await);

        enable(&mut first, true).await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().subscribers == 2
            })
            .await
        );
        first.close(None).await.unwrap();
        assert!(
            wait_until(Duration::from_secs(2), || {
                capture.health().subscribers == 1
            })
            .await
        );
        second.close(None).await.unwrap();
        assert!(
            wait_until(Duration::from_secs(2), || {
                capture.health().subscribers == 0
            })
            .await
        );
        server.abort();
    }

    #[tokio::test]
    async fn malformed_commands_leave_socket_usable() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture.clone(), monitor).await;

        let mut socket = connect_ws(addr, None).await;
        read_hello(&mut socket).await;

        send_text(&mut socket, "not json").await;
        send_text(&mut socket, "[]").await;
        send_text(&mut socket, "{\"type\":\"enable\",\"value\":\"true\"}").await;
        send_text(&mut socket, "{\"type\":\"unknown\"}").await;
        send_text(&mut socket, "{}").await;
        socket
            .send(ClientMessage::Binary(vec![1, 2, 3].into()))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(capture.health().subscribers, 0);

        enable(&mut socket, true).await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().subscribers == 1
            })
            .await
        );
        capture.publish_frame(vec![0xAA, 0xBB]);
        assert_eq!(expect_binary(&mut socket).await, vec![0xAA, 0xBB]);
        socket.close(None).await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn latest_wins_lag_skips_to_newest_packet() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture.clone(), monitor).await;

        let mut socket = connect_ws(addr, None).await;
        read_hello(&mut socket).await;
        enable(&mut socket, true).await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().subscribers == 1
            })
            .await
        );

        // Two synchronous sends fill and overwrite the capacity-1 broadcast slot.
        capture.publish_frame(vec![1, 1, 1]);
        capture.publish_frame(vec![2, 2, 2]);

        let newest = expect_binary(&mut socket).await;
        assert_eq!(newest, vec![2, 2, 2]);
        assert!(expect_no_binary(&mut socket, Duration::from_millis(100)).await);
        socket.close(None).await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn depth_config_websocket_updates_status_pending_and_hello() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture.clone(), monitor).await;

        let mut socket = connect_ws(addr, None).await;
        read_hello(&mut socket).await;

        let expect_config = |capture: &CaptureHandle, expected: serde_json::Value, label: &str| {
            let capture = capture.clone();
            let expected = expected.clone();
            let label = label.to_string();
            async move {
                assert!(
                    wait_until(Duration::from_secs(1), || {
                        serde_json::to_value(capture.health().depth_config)
                            .is_ok_and(|value| value == expected)
                    })
                    .await,
                    "timed out waiting for depth_config {label}: {}",
                    serde_json::to_value(capture.health().depth_config).unwrap()
                );
            }
        };

        let default_temporal = serde_json::json!({
            "enabled": true,
            "persistency": "VALID_2_IN_LAST_4",
            "alpha": 0.4,
            "delta": 0,
        });
        let default_spatial = serde_json::json!({
            "enabled": false,
            "hole_filling_radius": 2,
            "alpha": 0.5,
            "delta": 0,
            "num_iterations": 1,
        });

        send_text(
            &mut socket,
            r#"{"type":"depth_config","confidence":999,"median":"BOGUS","speckle":"yes"}"#,
        )
        .await;
        expect_config(
            &capture,
            serde_json::json!({
                "confidence": 255,
                "median": "KERNEL_7x7",
                "speckle": true,
                "temporal": default_temporal.clone(),
                "spatial": default_spatial.clone(),
            }),
            "after invalid values",
        )
        .await;

        send_text(
            &mut socket,
            r#"{"type":"depth_config","confidence":120}"#,
        )
        .await;
        expect_config(
            &capture,
            serde_json::json!({
                "confidence": 120,
                "median": "KERNEL_7x7",
                "speckle": true,
                "temporal": default_temporal.clone(),
                "spatial": default_spatial.clone(),
            }),
            "after confidence only",
        )
        .await;

        // Partial nested update preserves omitted nested fields.
        send_text(
            &mut socket,
            r#"{"type":"depth_config","temporal":{"enabled":false,"persistency":"VALID_1_IN_LAST_8","alpha":0.25}}"#,
        )
        .await;
        expect_config(
            &capture,
            serde_json::json!({
                "confidence": 120,
                "median": "KERNEL_7x7",
                "speckle": true,
                "temporal": {
                    "enabled": false,
                    "persistency": "VALID_1_IN_LAST_8",
                    "alpha": 0.25,
                    "delta": 0,
                },
                "spatial": default_spatial.clone(),
            }),
            "after partial temporal update",
        )
        .await;

        send_text(
            &mut socket,
            r#"{"type":"depth_config","temporal":{"persistency":null,"alpha":null},"spatial":{"enabled":true,"hole_filling_radius":4,"alpha":0.3,"delta":20,"num_iterations":3}}"#,
        )
        .await;
        expect_config(
            &capture,
            serde_json::json!({
                "confidence": 120,
                "median": "KERNEL_7x7",
                "speckle": true,
                "temporal": {
                    "enabled": false,
                    "persistency": "VALID_1_IN_LAST_8",
                    "alpha": 0.25,
                    "delta": 0,
                },
                "spatial": {
                    "enabled": true,
                    "hole_filling_radius": 4,
                    "alpha": 0.3,
                    "delta": 20,
                    "num_iterations": 3,
                },
            }),
            "after null temporal fields and spatial update",
        )
        .await;

        // Malformed nested values and PERSISTENCY_INDEFINITELY normalize without closing the socket.
        send_text(
            &mut socket,
            r#"{"type":"depth_config","temporal":"bad","spatial":[1,2],"confidence":null}"#,
        )
        .await;
        expect_config(
            &capture,
            serde_json::json!({
                "confidence": 120,
                "median": "KERNEL_7x7",
                "speckle": true,
                "temporal": default_temporal.clone(),
                "spatial": default_spatial.clone(),
            }),
            "after malformed nested objects",
        )
        .await;

        send_text(
            &mut socket,
            r#"{"type":"depth_config","temporal":{"persistency":"PERSISTENCY_INDEFINITELY","alpha":9,"delta":-4}}"#,
        )
        .await;
        expect_config(
            &capture,
            serde_json::json!({
                "confidence": 120,
                "median": "KERNEL_7x7",
                "speckle": true,
                "temporal": {
                    "enabled": true,
                    "persistency": "VALID_2_IN_LAST_4",
                    "alpha": 1.0,
                    "delta": 0,
                },
                "spatial": default_spatial.clone(),
            }),
            "after indefinite persistence and clamping",
        )
        .await;

        send_text(
            &mut socket,
            r#"{"type":"depth_config","median":"KERNEL_3x3","speckle":false}"#,
        )
        .await;
        expect_config(
            &capture,
            serde_json::json!({
                "confidence": 120,
                "median": "KERNEL_3x3",
                "speckle": false,
                "temporal": {
                    "enabled": true,
                    "persistency": "VALID_2_IN_LAST_4",
                    "alpha": 1.0,
                    "delta": 0,
                },
                "spatial": default_spatial.clone(),
            }),
            "after median and speckle",
        )
        .await;

        send_text(
            &mut socket,
            r#"{"type":"depth_config","confidence":null,"median":"MEDIAN_OFF"}"#,
        )
        .await;
        let final_config = serde_json::json!({
            "confidence": 120,
            "median": "MEDIAN_OFF",
            "speckle": false,
            "temporal": {
                "enabled": true,
                "persistency": "VALID_2_IN_LAST_4",
                "alpha": 1.0,
                "delta": 0,
            },
            "spatial": default_spatial.clone(),
        });
        expect_config(&capture, final_config.clone(), "after null confidence").await;

        assert_eq!(
            capture.pending_depth_config(),
            Some(DepthConfig {
                confidence: 120,
                median: MedianFilter::Off,
                speckle: false,
                temporal: crate::capture::TemporalConfig {
                    enabled: true,
                    persistency: crate::capture::TemporalPersistency::Valid2InLast4,
                    alpha: 1.0,
                    delta: 0,
                },
                spatial: crate::capture::SpatialConfig::default(),
            })
        );

        let (status, _, body) = http_get(addr, "/healthz").await;
        assert_eq!(status, 200);
        let health: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(health["depth_config"], final_config);

        let mut fresh = connect_ws(addr, None).await;
        let hello = read_hello(&mut fresh).await;
        assert_eq!(hello["depth_config"], final_config);
        fresh.close(None).await.unwrap();
        socket.close(None).await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn stabilization_config_websocket_updates_status_and_hello() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture.clone(), monitor).await;

        let mut socket = connect_ws(addr, None).await;
        let hello = read_hello(&mut socket).await;
        assert_eq!(hello["protocol"], 2);
        assert_eq!(hello["stabilization"], serde_json::json!({"validity_hold": 2}));

        send_text(
            &mut socket,
            r#"{"type":"stabilization_config","validity_hold":4}"#,
        )
        .await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().stabilization.validity_hold == 4
            })
            .await
        );
        let (status, _, body) = http_get(addr, "/healthz").await;
        assert_eq!(status, 200);
        let health: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(health["stabilization"], serde_json::json!({"validity_hold": 4}));

        // Finite numbers round to the nearest integer and clamp to 0..=5.
        send_text(
            &mut socket,
            r#"{"type":"stabilization_config","validity_hold":9}"#,
        )
        .await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().stabilization.validity_hold == 5
            })
            .await
        );
        send_text(
            &mut socket,
            r#"{"type":"stabilization_config","validity_hold":2.5}"#,
        )
        .await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().stabilization.validity_hold == 3
            })
            .await
        );

        // Malformed values normalize to the default 2 without closing the socket.
        send_text(
            &mut socket,
            r#"{"type":"stabilization_config","validity_hold":"bogus"}"#,
        )
        .await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().stabilization.validity_hold == 2
            })
            .await
        );
        assert_eq!(capture.health().state, "starting");

        // A missing field keeps the current value rather than resetting it.
        send_text(
            &mut socket,
            r#"{"type":"stabilization_config","validity_hold":4}"#,
        )
        .await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().stabilization.validity_hold == 4
            })
            .await
        );
        send_text(&mut socket, r#"{"type":"stabilization_config"}"#).await;
        assert!(
            !wait_until(Duration::from_millis(100), || {
                capture.health().stabilization.validity_hold != 4
            })
            .await
        );

        let mut fresh = connect_ws(addr, None).await;
        let fresh_hello = read_hello(&mut fresh).await;
        assert_eq!(fresh_hello["protocol"], 2);
        assert_eq!(fresh_hello["stabilization"], serde_json::json!({"validity_hold": 4}));
        fresh.close(None).await.unwrap();
        socket.close(None).await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn reconnect_reaches_capture_without_changing_monitor() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        monitor.feed_bytes(
            b"W3S1 uptime_ms=5000 state=STREAMING frames=3 fps_x10=150 last_ms=20 bytes=300 last_bytes=100 min_bytes=90 max_bytes=110 timeouts=0 crc_errors=0 protocol_errors=0 incomplete=0 size_errors=0 bad_magic=0 magic=FFD8\n",
        );
        let monitor_before = monitor.health();
        let (addr, server) = spawn_server(capture.clone(), monitor.clone()).await;

        let mut socket = connect_ws(addr, None).await;
        read_hello(&mut socket).await;
        send_text(&mut socket, "{\"type\":\"reconnect\"}").await;
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.reconnect_count() == 1
            })
            .await
        );
        assert_eq!(capture.health().state, "reconnecting");
        let monitor_after = monitor.health();
        for key in [
            "state",
            "uptime_ms",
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
            assert_eq!(monitor_after.get(key), monitor_before.get(key), "monitor field {key} changed");
        }
        socket.close(None).await.unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn static_assets_carry_cache_headers() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture, monitor).await;

        let (status, headers, body) = http_get(addr, "/").await;
        assert_eq!(status, 200);
        assert_eq!(headers.get("cache-control").map(String::as_str), Some("no-cache"));
        assert!(
            headers
                .get("content-type")
                .is_some_and(|value| value.starts_with("text/html"))
        );
        assert!(std::str::from_utf8(&body).unwrap().contains("<canvas"));
        assert!(std::str::from_utf8(&body).unwrap().contains("runtime-info"));

        let (status, headers, body) = http_get(addr, "/app.js").await;
        assert_eq!(status, 200);
        assert_eq!(headers.get("cache-control").map(String::as_str), Some("no-cache"));
        assert!(
            headers
                .get("content-type")
                .is_some_and(|value| value.contains("javascript"))
        );
        assert!(!body.is_empty());

        let (status, headers, body) = http_get(addr, "/style.css").await;
        assert_eq!(status, 200);
        assert_eq!(headers.get("cache-control").map(String::as_str), Some("no-cache"));
        assert!(
            headers
                .get("content-type")
                .is_some_and(|value| value.starts_with("text/css"))
        );
        assert!(!body.is_empty());

        let (status, headers, body) = http_get(addr, "/geom.wasm").await;
        assert_eq!(status, 200);
        assert_eq!(headers.get("cache-control").map(String::as_str), Some("no-cache"));
        assert_eq!(
            headers.get("content-type").map(String::as_str),
            Some("application/wasm")
        );
        assert!(body.starts_with(b"\0asm"));
        server.abort();
    }

    #[tokio::test]
    async fn health_schema_host_and_esp32() {
        let capture = CaptureHandle::mock();
        capture.set_mock_status(|status| {
            status.state = "running".to_string();
            status.error = None;
            status.frame_error = None;
            status.device = Some(DeviceMeta {
                name: "oak-test".to_string(),
                mxid: "MXID123".to_string(),
                platform: "RVC2".to_string(),
                usb: "SUPER".to_string(),
                depthai: "3.12.0".to_string(),
                cameras: vec![
                    "CAM_A".to_string(),
                    "CAM_B".to_string(),
                    "CAM_C".to_string(),
                ],
                intrinsics: Intrinsics {
                    fx: 500.0,
                    fy: 500.0,
                    cx: 320.0,
                    cy: 180.0,
                },
            });
            status.intrinsics = Some(Intrinsics {
                fx: 500.0,
                fy: 500.0,
                cx: 320.0,
                cy: 180.0,
            });
            status.frames_sent = 12;
            status.fps = 14.5;
        });
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture, monitor.clone()).await;

        let (status, headers, body) = http_get(addr, "/healthz").await;
        assert_eq!(status, 200);
        assert_eq!(headers.get("cache-control").map(String::as_str), Some("no-store"));
        let value: Value = serde_json::from_slice(&body).unwrap();
        for key in [
            "state",
            "error",
            "frame_error",
            "device",
            "intrinsics",
            "grid",
            "depth_config",
            "stabilization",
            "frames_sent",
            "fps",
            "subscribers",
            "preview_subscribers",
            "esp32",
            "build",
        ] {
            assert!(value.get(key).is_some(), "missing {key}");
        }
        assert_eq!(value["build"]["commit"], env!("OAK3D_COMMIT"));
        assert_eq!(value["state"], "running");
        assert_eq!(
            value["depth_config"],
            serde_json::json!({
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
        assert_eq!(value["stabilization"], serde_json::json!({"validity_hold": 2}));
        assert_eq!(value["frames_sent"], 12);
        assert_eq!(value["fps"], 14.5);
        assert_eq!(value["grid"]["cols"], 160);
        assert_eq!(value["grid"]["rows"], 90);
        assert_eq!(value["grid"]["stride"], 4);
        assert_eq!(value["grid"]["src_w"], 640);
        assert_eq!(value["grid"]["src_h"], 360);
        let device = value["device"].as_object().unwrap();
        assert_eq!(device.len(), 7);
        for key in [
            "name",
            "mxid",
            "platform",
            "usb",
            "depthai",
            "cameras",
            "intrinsics",
        ] {
            assert!(device.contains_key(key), "device missing {key}");
        }
        assert_eq!(device["usb"], "SUPER");
        assert_eq!(device["depthai"], "3.12.0");

        let esp32 = value["esp32"].as_object().unwrap();
        assert_eq!(esp32.len(), 3);
        assert_eq!(esp32["state"], "offline");
        assert!(esp32["last_summary_ms"].is_null());

        monitor.feed_bytes(
            b"W3S1 uptime_ms=5000 state=STREAMING frames=3 fps_x10=153 last_ms=20 bytes=300 last_bytes=100 min_bytes=90 max_bytes=110 timeouts=0 crc_errors=1 protocol_errors=0 incomplete=0 size_errors=0 bad_magic=0 magic=FFD8\n",
        );
        let (status, _, body) = http_get(addr, "/healthz").await;
        assert_eq!(status, 200);
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["esp32"]["state"], "streaming");
        assert_eq!(value["esp32"]["frames"], 3);
        assert_eq!(value["esp32"]["fps"], 15.3);
        assert_eq!(value["esp32"]["crc_errors"], 1);
        assert_eq!(value["esp32"]["magic"], "FFD8");
        server.abort();
    }

    #[tokio::test]
    async fn mjpeg_frames_bytes_and_cleans_up_preview_subscriber() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture.clone(), monitor).await;

        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(format!("GET /preview.mjpg HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let (status, headers, leftover) = read_response_head(&mut stream).await;
        assert_eq!(status, 200);
        assert_eq!(
            headers.get("content-type").map(String::as_str),
            Some("multipart/x-mixed-replace; boundary=frame")
        );
        assert_eq!(headers.get("cache-control").map(String::as_str), Some("no-store"));

        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().preview_subscribers == 1
            })
            .await
        );

        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x01, 0x02, 0x03];
        capture.publish_preview(jpeg.clone());
        let expected = [
            format!(
                "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                jpeg.len()
            )
            .into_bytes(),
            jpeg.clone(),
            b"\r\n".to_vec(),
        ]
        .concat();

        let mut raw_body = leftover;
        let mut decoded = Vec::new();
        decode_chunked(&mut raw_body, &mut decoded);
        while decoded.len() < expected.len() {
            read_chunked_step(&mut stream, &mut raw_body, &mut decoded, Duration::from_secs(2))
                .await;
        }
        assert_eq!(&decoded[..expected.len()], expected.as_slice());

        drop(stream);
        assert!(
            wait_until(Duration::from_secs(2), || {
                capture.health().preview_subscribers == 0
            })
            .await
        );
        server.abort();
    }

    #[tokio::test]
    async fn slow_websocket_reader_receives_newest_frame_with_bounded_backlog() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture.clone(), monitor).await;

        let stream = connect_with_small_recv_window(addr).await;
        let (mut socket, _) =
            tokio_tungstenite::client_async(format!("ws://{addr}/ws"), stream)
                .await
                .expect("ws connect");

        let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
            .await
            .expect("hello timeout")
            .expect("hello missing")
            .expect("hello error");
        let ClientMessage::Text(text) = message else {
            panic!("unexpected hello frame: {message:?}");
        };
        let hello: Value = serde_json::from_str(text.as_str()).expect("hello JSON");
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["protocol"], 2);

        socket
            .send(ClientMessage::Text(
                "{\"type\":\"enable\",\"value\":true}".into(),
            ))
            .await
            .expect("send enable");
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().subscribers == 1
            })
            .await
        );

        // Publish 30 W3D2-sized packets without reading from the socket.
        for seq in 0..30_u8 {
            capture.publish_frame(vec![seq; 72_000]);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;

        let mut received = 0_usize;
        let newest = loop {
            let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
                .await
                .expect("binary timeout")
                .expect("socket closed")
                .expect("socket error");
            match message {
                ClientMessage::Binary(bytes) => {
                    received += 1;
                    if bytes.first() == Some(&29) {
                        break bytes;
                    }
                }
                ClientMessage::Ping(_) | ClientMessage::Pong(_) => {}
                ClientMessage::Text(text) => {
                    panic!("unexpected text frame: {}", text.as_str())
                }
                other => panic!("unexpected ws frame: {other:?}"),
            }
        };
        assert_eq!(newest.len(), 72_000);
        assert!(newest.iter().all(|byte| *byte == 29));
        assert!(
            received <= 6,
            "slow websocket reader received {received} frames before newest"
        );

        let _ = socket.close(None).await;
        server.abort();
    }

    #[tokio::test]
    async fn slow_preview_reader_receives_newest_frame_with_bounded_backlog() {
        let capture = CaptureHandle::mock();
        let monitor = Esp32Monitor::mock();
        let (addr, server) = spawn_server(capture.clone(), monitor).await;

        let mut stream = connect_with_small_recv_window(addr).await;
        stream
            .write_all(format!("GET /preview.mjpg HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let (status, headers, leftover) = read_response_head(&mut stream).await;
        assert_eq!(status, 200);
        assert_eq!(
            headers.get("content-type").map(String::as_str),
            Some("multipart/x-mixed-replace; boundary=frame")
        );
        assert!(
            wait_until(Duration::from_secs(1), || {
                capture.health().preview_subscribers == 1
            })
            .await
        );

        // Publish 40 JPEGs without reading body chunks. Without the send-buffer
        // cap the default ~2.6 MB socket buffer queues all 40 (840 KB), so the
        // failure remains unambiguous.
        for seq in 0..40_u8 {
            capture.publish_preview(vec![seq; 21_000]);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;

        let mut raw_body = leftover;
        let mut decoded = Vec::new();
        decode_chunked(&mut raw_body, &mut decoded);
        let mut frames = Vec::new();
        decode_preview_frames(&mut decoded, &mut frames);
        while !frames.iter().any(|frame| frame.first() == Some(&39)) {
            read_chunked_step(&mut stream, &mut raw_body, &mut decoded, Duration::from_secs(2))
                .await;
            decode_preview_frames(&mut decoded, &mut frames);
        }
        assert!(frames.iter().all(|frame| frame.len() == 21_000));
        let sequence: Vec<u8> = frames.iter().map(|frame| frame[0]).collect();
        // Clause 64 KiB effective send buffer + 64 KiB effective receive window
        // + hyper's user-space write buffer + the newest frame. Tokio's
        // vectored TcpStream selects hyper's 16-chunk queue (~6 JPEGs), and even
        // the non-vectored flatten path is capped at DEFAULT_MAX_BUFFER_SIZE
        // (417,792 B, ~20 JPEGs); the worst case is ~28 frames, while the
        // uncapped baseline delivers all 40.
        assert!(
            frames.len() <= 30,
            "slow preview reader received {} frames before newest: {sequence:?}",
            frames.len()
        );

        drop(stream);
        server.abort();
    }
}
