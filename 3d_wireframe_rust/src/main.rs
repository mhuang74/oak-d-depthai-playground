use std::process::ExitCode;

use axum::serve::ListenerExt;
use oak3d::capture::CaptureHandle;
use oak3d::monitor::Esp32Monitor;

struct Options {
    host: String,
    port: u16,
    fps: f32,
    esp32_uart: String,
    no_esp32: bool,
}

fn parse_args() -> Result<Options, String> {
    let mut host = "0.0.0.0".to_string();
    let mut port: u16 = 8081;
    let mut fps: f32 = 15.0;
    let mut esp32_uart = "/dev/ttyUSB0".to_string();
    let mut uart_flag = false;
    let mut no_esp32 = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--host" => {
                host = args
                    .next()
                    .ok_or_else(|| "missing value for --host".to_string())?;
            }
            "--port" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --port".to_string())?;
                let parsed: u32 = value
                    .parse()
                    .map_err(|_| format!("invalid --port value: {value}"))?;
                if !(1..=65535).contains(&parsed) {
                    return Err(format!("port must be within 1..65535, got {parsed}"));
                }
                port = parsed as u16;
            }
            "--fps" => {
                let value = args
                    .next()
                    .ok_or_else(|| "missing value for --fps".to_string())?;
                let parsed: f32 = value
                    .parse()
                    .map_err(|_| format!("invalid --fps value: {value}"))?;
                if !parsed.is_finite() {
                    return Err(format!("invalid --fps value: {value}"));
                }
                fps = parsed.clamp(1.0, 60.0);
            }
            "--esp32-uart" => {
                esp32_uart = args
                    .next()
                    .ok_or_else(|| "missing value for --esp32-uart".to_string())?;
                uart_flag = true;
            }
            "--no-esp32" => {
                no_esp32 = true;
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    if no_esp32 && uart_flag {
        return Err("conflicting arguments: --no-esp32 and --esp32-uart".to_string());
    }

    Ok(Options {
        host,
        port,
        fps,
        esp32_uart,
        no_esp32,
    })
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut terminate =
            signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let options = match parse_args() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("oak3d: {message}");
            return ExitCode::from(2);
        }
    };

    // Open the UART monitor before any DepthAI device or pipeline is opened.
    let monitor = if options.no_esp32 {
        Esp32Monitor::disabled()
    } else {
        Esp32Monitor::open(&options.esp32_uart)
    };
    let capture = CaptureHandle::start(options.fps);

    let app = oak3d::server::router(capture.clone(), monitor.clone());
    let listener = match tokio::net::TcpListener::bind((options.host.as_str(), options.port)).await
    {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("oak3d: bind {}:{} failed: {error}", options.host, options.port);
            capture.stop();
            monitor.stop().await;
            return ExitCode::FAILURE;
        }
    };
    let listener = listener.tap_io(oak3d::server::tune_accepted_stream);

    println!("HTTP: http://{}:{}", options.host, options.port);
    if !matches!(options.host.as_str(), "127.0.0.1" | "::1" | "localhost") {
        println!(
            "WARNING: listening on all interfaces; the page has no authentication; expose only on a trusted network (Tailscale)"
        );
    }

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        });
        if let Err(error) = server.await {
            eprintln!("oak3d: HTTP server error: {error}");
        }
    });

    tokio::pin!(server_task);
    tokio::select! {
        _ = shutdown_signal() => {}
        _ = &mut server_task => {}
    }

    // Stop accepting connections, then stop capture/pipeline before the UART reader.
    let _ = shutdown_tx.send(());
    capture.stop();
    monitor.stop().await;
    server_task.abort();
    let _ = server_task.await;
    ExitCode::SUCCESS
}
