"""Hold the landmark-only pose pipeline on the RVC2 and reopen it after a link loss.

The RVC2 only runs the pipeline while a host owns the link, so this process stays
connected for the whole session; the ESP32 is the only consumer of the SPI stream.
Ctrl-C or `docker stop oak-posture` ends the session and closes the device.
"""
import argparse
import signal
import sys

import depthai as dai

from pipeline import LANDMARK_MODELS, build_pipeline, frame_geometry
from runner import supervise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model", choices=sorted(LANDMARK_MODELS), default="full",
                        help="landmark model (default full)")
    parser.add_argument("--fps", type=float, default=20.0,
                        help="camera preview frame rate (default 20)")
    parser.add_argument("--frame-height", type=float, default=640.0,
                        help="preview height in pixels, snapped to a valid ISP scale (default 640)")
    parser.add_argument("--roi-size", type=float, default=None,
                        help="acquisition ROI side as a fraction of the preview width "
                             "(default: the full preview height)")
    parser.add_argument("--verbose", action="store_true",
                        help="forward device logs to this terminal")
    parser.add_argument("--retry-delay", type=float, default=3.0,
                        help="seconds between reopen attempts (default 3)")
    args = parser.parse_args()
    if args.fps <= 0:
        parser.error("--fps must be positive")
    if args.roi_size is not None and not 0 < args.roi_size <= 1.0:
        parser.error("--roi-size must be in (0, 1]")

    # docker stop sends SIGTERM; turn it into SystemExit so supervise()'s finally
    # closes the device instead of leaving it to the device watchdog.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))

    scale_nd, img_w, img_h, pad_h = frame_geometry(args.frame_height)
    roi = args.roi_size if args.roi_size is not None else img_h / img_w
    print(f"preview {img_w}x{img_h} isp {scale_nd[0]}/{scale_nd[1]} pad_h {pad_h} "
          f"model {args.model} fps {args.fps:g} roi {roi:.4f}", flush=True)

    def open_device():
        device = dai.Device(build_pipeline(model=args.model, fps=args.fps,
                                          frame_height=args.frame_height,
                                          roi_size=args.roi_size))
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
