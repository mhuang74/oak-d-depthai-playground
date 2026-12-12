#!/usr/bin/env python3
"""Upload the JPEG-over-SPI pipeline to the OAK-D-IoT and keep it running."""

import time

import depthai as dai

STREAM = "spipreview"
VIDEO_SIZE = (640, 360)
FPS = 15
QUALITY = 60


def build_pipeline():
    pipeline = dai.Pipeline()

    cam = pipeline.create(dai.node.ColorCamera)
    cam.setResolution(dai.ColorCameraProperties.SensorResolution.THE_1080_P)
    cam.setInterleaved(False)
    cam.setColorOrder(dai.ColorCameraProperties.ColorOrder.BGR)
    cam.setVideoSize(*VIDEO_SIZE)
    cam.setFps(FPS)

    encoder = pipeline.create(dai.node.VideoEncoder)
    encoder.setDefaultProfilePreset(FPS, dai.VideoEncoderProperties.Profile.MJPEG)
    encoder.setQuality(QUALITY)

    spi_out = pipeline.create(dai.node.SPIOut)
    spi_out.setStreamName(STREAM)
    spi_out.setBusId(0)
    spi_out.input.setBlocking(False)
    spi_out.input.setQueueSize(1)

    cam.video.link(encoder.input)
    encoder.bitstream.link(spi_out.input)
    return pipeline


def main():
    pipeline = build_pipeline()
    print(
        f"Uploading ColorCamera {VIDEO_SIZE[0]}x{VIDEO_SIZE[1]}@{FPS} -> "
        f"VideoEncoder(MJPEG q{QUALITY}) -> SPIOut('{STREAM}')",
        flush=True,
    )
    with dai.Device(pipeline) as device:
        print(
            f"Connected: {device.getDeviceName()} | USB {device.getUsbSpeed()}",
            flush=True,
        )
        while not device.isClosed():
            time.sleep(1)


if __name__ == "__main__":
    main()
