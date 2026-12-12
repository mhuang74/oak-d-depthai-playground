#!/usr/bin/env python3
"""Upload the JPEG-over-SPI pipeline to the OAK-D-IoT and keep it running."""

import time

import depthai as dai

STREAM = "spipreview"


def build_pipeline():
    pipeline = dai.Pipeline()

    cam = pipeline.create(dai.node.ColorCamera)
    cam.setResolution(dai.ColorCameraProperties.SensorResolution.THE_1080_P)
    cam.setInterleaved(False)
    cam.setColorOrder(dai.ColorCameraProperties.ColorOrder.BGR)

    encoder = pipeline.create(dai.node.VideoEncoder)
    encoder.setDefaultProfilePreset(
        1920, 1080, 30, dai.VideoEncoderProperties.Profile.MJPEG
    )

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
        f"Uploading ColorCamera -> VideoEncoder(MJPEG) -> SPIOut('{STREAM}')",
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
