# OAK-D-IoT JPEG over SPI

Firmware on an ESP32 that receives encoded camera frames from a DepthAI board over SPI,
and the host script that uploads the pipeline producing them.

## Language

**RVC2**:
The DepthAI vision processor on the OAK-D-IoT-40 that owns the color camera, encodes
frames, and holds the uploaded pipeline.
_Avoid_: Myriad, VPU, the camera

**Host**:
The machine-side process that uploads a pipeline to the RVC2 over USB.
_Avoid_: client, server, PC

**Pipeline**:
A graph uploaded to the RVC2 at runtime, together with any host nodes running in the host
process: in `jpeg_webserver`, ColorCamera → VideoEncoder → SPIOut; in `posture_coach`,
ColorCamera → landmark NN → Script → SPIOut; in `3d_wireframe_v3` and
`3d_wireframe_rust`, device nodes feed a host node that emits wireframe packets.
_Avoid_: program, app, firmware

**Firmware**:
The image built in this repo and flashed to the ESP32.
_Avoid_: app, program, sketch

**Stream**:
A named channel on the SPI link that the pipeline writes and the firmware reads. The name
is the contract between the two sides.
_Avoid_: topic, port, channel

**Frame**:
One complete JPEG image carried as a single SPI message.
_Avoid_: image, picture, packet

**Chunk**:
A fixed-size SPI transfer that carries part of a frame; a frame is reassembled by summing
chunk sizes.
_Avoid_: packet, block, fragment

**Handshake line**:
The RVC2's active-low ready signal into the ESP32; each falling edge permits one SPI
transaction.
_Avoid_: interrupt pin, ready pin, IRQ

**magic=FFD8**:
The first two received bytes of a frame, the JPEG start-of-image marker. Its presence is
the firmware's evidence that a payload really is a JPEG.
_Avoid_: header, signature

**Boot mode**:
The RVC2 enumerating as a USB boot device, with the pipeline uploaded at runtime and
nothing resident in NOR flash.
_Avoid_: DFU, recovery mode

**Download mode**:
The ESP32 held in its serial bootloader by the auto-reset lines, waiting for a flash
write.
_Avoid_: bootloader mode, flash mode, reset mode

**Stale pipeline**:
A pipeline still running on the RVC2 from an earlier host session. It keeps the SPI link
busy with no host attached, so incoming frames never prove the current host script works.
_Avoid_: leftover, zombie, orphan

**Snapshot**:
The most recently completed Frame, served as a single JPEG on request; it is not captured
on demand and is at most one frame interval old.
_Avoid_: still, photo, current frame

**Live feed**:
An HTTP MJPEG response carrying successive Snapshots to a client. Distinct from an SPI
Stream; a client that falls behind skips Snapshots, never queues them.
_Avoid_: video stream, stream, feed

**Frame drop**:
A completed Frame not published because the previous Snapshot is still in use or the Frame
exceeds the frame buffer. A dropped Frame is never partially served.
_Avoid_: skipped frame, lost frame

**Station**:
The ESP32 acting as a WiFi client joined to an external access point.
_Avoid_: client mode, STA

**SoftAP**:
A WiFi access point hosted by the ESP32 itself; here the `oak-jpeg` network.
_Avoid_: AP, hotspot

**SoftAP fallback**:
The ESP32's own WiFi network, started when a configured station network has supplied no IP
for 30 seconds; it stays up after a later station connection.
_Avoid_: AP fallback, fallback mode

**Monitor**:
The ESP32-WROOM role that observes the RVC2's SPI preview and reports its transport activity; it does not control the pipeline.
_Avoid_: controller.

**Summary**:
A periodic report of SPI preview activity and integrity counters. It is evidence for that stream only, not proof of full pipeline health.
_Avoid_: device health, pipeline proof.

## 3D wireframe

**Depth map**:
The 640x360 stereo depth frame aligned to `CAM_A`, in millimetres, where 0 marks an
invalid pixel. The host node reduces each 4x4 block of it into one depth cell.
_Avoid_: disparity, range image, depth stream

**Host node**:
A pipeline node whose processing runs in the host process instead of on the RVC2,
receiving synchronized device inputs and producing a host-side output.
_Avoid_: host script, worker, offload

**Capture**:
A synchronized depth/RGB pairing produced by the host node from matching input frames.
_Avoid_: snapshot, grab, sample

**Depth cell**:
One 4x4 block of the 640x360 depth map reduced to a single depth sample in the 160x90
vertex grid.
_Avoid_: block, pixel, bin

**Validity hold**:
The number of consecutive frames a missing or sparse depth cell may keep its last value
before becoming invalid; 0 disables the hold.
_Avoid_: persistence, timeout, linger

**Stabilization config**:
The global host setting controlling validity hold, shared by every page.
_Avoid_: smoothing, filter settings, params

**Vertex grid**:
The 160x90 lattice of depth cells emitted by the host node; the page subsamples it to its
own grid columns and rows.
_Avoid_: mesh grid, point lattice, heightmap

**Wireframe**:
Valid vertices from the vertex grid joined by right/down links that survive the
discontinuity and maximum-link-length filters. Links are colored by metric depth on the
`Min depth`/`Max depth` scale — the same mapping as the depth preview — while orbit-camera
depth only orders the paint.
_Avoid_: mesh, point cloud, surface

**Wireframe packet**:
One binary WebSocket message: magic `W3D2`, a padded JSON header carrying frame metadata
(`seq`, `t_ms`, `fps`, `dropped`, `sync_skew_us`) and cell aggregates, the 160x90 uint16
depth grid, and the 160x90 RGB grid.
_Avoid_: frame, payload, message

**Color preview**:
The host's MJPEG color preview of the RGB camera, served on `/preview.mjpg` and
independent of the wireframe. It is the full `CAM_A` field of view at 640x360, not a
different camera or a crop.
_Avoid_: feed, stream, video

**Depth preview**:
The page's 160x90 turbo thumbnail of the current depth grid, colored on the same metric
`Min depth`/`Max depth` scale as the wireframe.
_Avoid_: depth map view, heatmap, depth canvas

**Enabled**:
A page's subscription to wireframe packets. Each page toggles it independently; the host
node emits packets only while at least one page is subscribed.
_Avoid_: active, streaming, subscribed

**Depth config**:
The runtime `StereoDepthConfig` applied on the device: confidence threshold, median
filter, speckle filter, and temporal/spatial filters. It is global and shared by every
page.
_Avoid_: stereo settings, depth tuning, params

## Squat coach

**Runner**:
The host process that opens the RVC2, uploads the pose pipeline and holds the USB link for
the whole session, reopening the device after a link loss.
_Avoid_: uploader, client, server

**Acquisition ROI**:
The fixed centered square crop the landmark model searches when no body is tracked; it
replaces the detector as the place a pose is first found. Tracking replaces it while a body
is visible (both hips plus one knee), probing it every 10 lost frames and handing the crop
back to it after 40.
_Avoid_: default crop, search window, detection box

**Pose record**:
The compact landmark message the RVC2 sends over SPI to the ESP32: image landmarks with
visibility plus hip-centred world landmarks in metres.
_Avoid_: keypoint packet, landmark frame

**Pose stream**:
The SPI stream named `pose` that carries Pose records.
_Avoid_: pose channel, landmark stream

**Squat state**:
The current squat phase: `NO_POSE`, `STANDING`, `DESCENDING`, `BOTTOM`, or `ASCENDING`.
_Avoid_: pose, phase, mode

**Rep**:
One completed descent below the standing threshold and return to standing; a shallow rep is
still counted and carries the `SHALLOW` fault.
_Avoid_: repetition, count

**Fault**:
A coaching flaw attached to a completed rep: `SHALLOW`, `TORSO_LEAN`, or `ASYMMETRY`.
_Avoid_: error, warning

**Status page**:
The ESP32-hosted page and `/state` JSON reporting the current squat state, angles, rep
count, faults, event log, and link health.
_Avoid_: dashboard, UI
