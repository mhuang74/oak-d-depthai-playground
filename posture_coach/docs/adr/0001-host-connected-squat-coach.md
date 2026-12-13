# ADR 0001: Host-connected squat coach

Status: accepted

The RVC2 does not keep a pipeline when the host releases the USB link: with no host it
re-enumerates between `03e7:f63d` and `03e7:f63c` every ~10 s, and a running pose
pipeline (and `jpeg_webserver`'s lighter one) stops the moment its host process exits.
The coach therefore runs with the host connected: `host/main.py` opens the device,
uploads the pose pipeline and holds the link, reopening the device when DepthAI reports
it closed; the RVC2 still emits Pose records over SPIOut `pose` and the ESP32 is still
the only consumer and the status/event node.

Rejected: hostless operation (the RVC2 does not stay up without a host on this board,
bootloader 0.0.15); host-side coaching served from the host (the ESP32 firmware, SPI
link and squat engine already work and keep the page independent of the host).
