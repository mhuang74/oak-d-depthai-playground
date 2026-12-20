# ADR 0001: Host-side 3D wireframe UI

Status: accepted

## Context

The OAK-D-IoT-40 is wired to an ESP32 over SPI. The ESP32 firmware receives MJPEG frames
from a host-uploaded pipeline and serves them over WiFi. That SPI link is one-way: the
firmware only reads frames from the RVC2 and has no control channel back to the camera or
the pipeline. The ESP32 also has no access to the stereo depth map — only the encoded color
preview crosses the SPI wires.

The 3D wireframe needs the aligned stereo depth map, per-page enable/disable, runtime depth
configuration, presets, and interactive orbit/zoom. Those are host- and browser-side
concerns.

## Decision

Run the capture service and the HTTP/WebSocket server on the host, owned over USB, and
render the wireframe in the browser.

- `host/main.py` opens one `dai.Device`, uploads the stereo + RGB pipeline, and runs a
  Python `HostNode` (`WireframeNode`) with device-side input sync
  (`runSyncingOnDevice()`) that pairs synchronized depth and RGB frames, reduces each 4x4
  depth cell to a median sample, applies the host-side validity hold, and emits `W3D2`
  packets for a 160x90 vertex grid.
- The host publishes `W3D2` binary wireframe packets over a protocol 2 WebSocket and the
  color preview over MJPEG from one aiohttp server on `0.0.0.0:8081`.
- The page renders the wireframe with canvas 2D, owns the render parameters, presets, and
  PNG/PLY export, and keeps its enable state per tab.
- Depth configuration (`confidence`, `median`, `speckle`, temporal, and spatial filters)
  is sent to the host over the WebSocket; the host applies it as a `StereoDepthConfig` on
  the device. Validity hold is a separate host-side stabilization config shared by all
  pages.

An ESP32-served page was rejected: it would require new firmware to accept control
messages over SPI and to forward a depth map that the current pipeline never sends.

## Consequences

- The page exists only while the host container is running and the USB device is
  available. Stopping the host stops the pipeline and the page.
- Tuning depth behavior is a WebSocket message, applied at runtime without re-uploading
  the pipeline; validity hold updates the host node's shared stabilization config without
  resetting the device. Rendering parameters stay in the browser.
- Depth and RGB are paired from device-synchronized `HostNode` input groups, so source
  frames match by timestamp; `sync_skew_us` is reported in the `W3D2` header.
- Teardown calls `pipeline.stop()` and only closes the device if it is still open:
  DepthAI 3.13 closes the device during pipeline stop, and a redundant `device.close()`
  makes the RVC2 log a false `Device ... has crashed` report and crash dump.
- The ESP32/SPI firmware is unchanged; `jpeg_webserver/` and `hello_world/` are not part
  of this deployment.
- The service is published on `0.0.0.0:8081` for Tailscale access. It has no
  authentication; Tailscale is the trust boundary, and the port must not be exposed on a
  public interface.
- Browser WebSocket handshakes with a foreign `Origin` are rejected with 403, so a page on
  another origin cannot open the device's packet stream. This is not authentication
  against non-browser tailnet clients.
