"""Hold the pipeline on the RVC2 across USB link losses.

The RVC2 only runs its pipeline while a host owns the link, so the runner reopens
the device whenever DepthAI reports it closed or an API call fails.
"""
import time


class DeviceLost(Exception):
    """The open device stopped responding."""


def supervise(open_device, stop, log, *, heartbeat_interval=5.0, retry_delay=3.0,
              poll_interval=0.25, clock=time.monotonic, sleep=time.sleep):
    """Call open_device() until stop(); hold each device until it dies, then reopen."""
    while not stop():
        log("connecting...")
        device = None
        try:
            device = open_device()
            opened_at = clock()
            next_beat = opened_at + heartbeat_interval
            while True:
                if stop():
                    return
                if device.isClosed():
                    raise DeviceLost("device closed")
                now = clock()
                if now >= next_beat:
                    log(f"alive {now - opened_at:.0f} s")
                    next_beat = now + heartbeat_interval
                sleep(poll_interval)
        except DeviceLost as exc:
            log(f"link lost: {exc}")
        except Exception as exc:  # any device API failure means the link is gone
            stage = "open" if device is None else "link"
            log(f"{stage} error: {type(exc).__name__}: {exc}")
        finally:
            if device is not None:
                try:
                    device.close()
                except Exception:
                    pass
        if stop():
            return
        log(f"reconnecting in {retry_delay:.0f} s")
        sleep(retry_delay)
