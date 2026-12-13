"""Supervision loop tests: no depthai, no device."""
import re
import unittest

import runner


class FakeDevice:
    def __init__(self, now, closed_at=None):
        self.now, self.closed_at, self.closed = now, closed_at, False

    def isClosed(self):
        return self.closed_at is not None and self.now[0] >= self.closed_at

    def close(self):
        self.closed = True


def make_clock():
    now = [0.0]

    def sleep(seconds):
        now[0] += seconds

    return now, (lambda: now[0]), sleep


class SuperviseTest(unittest.TestCase):
    def test_reopens_after_link_loss(self):
        now, clock, sleep = make_clock()
        lines = []
        devices = []

        def open_device():
            device = FakeDevice(now, closed_at=6.0 if not devices else None)
            devices.append(device)
            return device

        runner.supervise(open_device, stop=lambda: now[0] >= 61,
                         log=lines.append, clock=clock, sleep=sleep)

        self.assertEqual(lines.count("connecting..."), 2)
        self.assertEqual(lines.count("link lost: device closed"), 1)
        self.assertEqual(lines.count("reconnecting in 3 s"), 1)
        self.assertTrue(any(re.match(r"^alive \d+ s$", line) for line in lines), lines)
        self.assertEqual(len(devices), 2)
        self.assertTrue(all(device.closed for device in devices))

    def test_open_failure_retries(self):
        now, clock, sleep = make_clock()
        lines = []
        attempts = []

        def open_device():
            attempts.append(now[0])
            if len(attempts) <= 2:
                raise RuntimeError("no device")
            return FakeDevice(now)

        runner.supervise(open_device, stop=lambda: now[0] >= 20,
                         log=lines.append, clock=clock, sleep=sleep)

        self.assertEqual(len(attempts), 3)
        self.assertGreaterEqual(attempts[2] - attempts[0], 6.0)
        self.assertEqual(lines.count("open error: RuntimeError: no device"), 2)
        self.assertEqual(lines.count("reconnecting in 3 s"), 2)

    def test_stop_before_first_open(self):
        lines = []
        calls = []

        runner.supervise(lambda: calls.append(1),
                         stop=lambda: True, log=lines.append)

        self.assertEqual(calls, [])
        self.assertEqual(lines, [])


if __name__ == "__main__":
    unittest.main()
