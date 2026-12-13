"""Hold the pose pipeline on the RVC2 and reopen it after a USB link loss.

The RVC2 only runs the pipeline while a host owns the link, so this process stays
connected for the whole session; the ESP32 is the only consumer of the SPI stream.
Ctrl-C or `docker stop oak-posture` ends the session and closes the device.
"""
import argparse
import signal
import sys

import depthai as dai

from pipeline import build_pipeline, frame_geometry
from runner import supervise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verbose", action="store_true",
                        help="forward device logs to this terminal")
    parser.add_argument("--retry-delay", type=float, default=3.0,
                        help="seconds between reopen attempts (default 3)")
    args = parser.parse_args()

    # docker stop sends SIGTERM; turn it into SystemExit so supervise()'s finally
    # closes the device instead of leaving it to the device watchdog.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))

    scale_nd, img_w, img_h, pad_h = frame_geometry()
    print(f"preview {img_w}x{img_h} isp {scale_nd[0]}/{scale_nd[1]} pad_h {pad_h}", flush=True)

    def open_device():
        device = dai.Device(build_pipeline())
        if args.verbose:
            device.setLogLevel(dai.LogLevel.DEBUG)
            device.setLogOutputLevel(dai.LogLevel.DEBUG)
        print(f"Connected: {device.getDeviceName()} | USB {device.getUsbSpeed()} | "
              f"{device.getMxId()}", flush=True)
        return device

    print("holding the device open; Ctrl-C or docker stop oak-posture to end", flush=True)
    try:
        supervise(open_device, stop=lambda: False,
                  log=lambda message: print(message, flush=True),
                  retry_delay=args.retry_delay)
    except (KeyboardInterrupt, SystemExit):
        print("stopped", flush=True)


if __name__ == "__main__":
    main()
