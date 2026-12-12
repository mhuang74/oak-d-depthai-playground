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
A graph uploaded to the RVC2 at runtime — here ColorCamera → VideoEncoder → SPIOut.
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
