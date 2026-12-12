"""Server tests: hub semantics, WebSocket protocol, origin check, static routes."""

import asyncio
import json
import unittest
from dataclasses import asdict

from aiohttp import client_exceptions, web
from aiohttp.test_utils import TestClient, TestServer

from capture import GRID, LatestHub, normalize_depth_config
from server import create_app


class LatestHubTest(unittest.IsolatedAsyncioTestCase):
    async def test_latest_wins_and_subscriber_count(self):
        hub = LatestHub(asyncio.get_running_loop(), maxsize=1)
        self.assertEqual(hub.subscriber_count, 0)
        hub.publish(b"ignored")
        q = hub.subscribe()
        self.assertEqual(hub.subscriber_count, 1)
        hub.publish(b"a")
        hub.publish(b"b")
        await asyncio.sleep(0)
        self.assertEqual(await q.get(), b"b")
        hub.unsubscribe(q)
        self.assertEqual(hub.subscriber_count, 0)
        hub.unsubscribe(q)
        self.assertEqual(hub.subscriber_count, 0)


class FakeCapture:
    def __init__(self):
        loop = asyncio.get_running_loop()
        self.frames = LatestHub(loop, 1)
        self.preview = LatestHub(loop, 1)
        self.depth = normalize_depth_config()
        self.state = "running"
        self.reconnects = 0

    def status(self):
        return {
            "state": self.state,
            "error": None,
            "frame_error": None,
            "device": {
                "name": "fake-oak",
                "mxid": "14442C1021A85BD700",
                "usb": "SUPER",
                "depthai": "2.30.0",
                "cameras": ["CAM_A", "CAM_B", "CAM_C"],
                "intrinsics": {"fx": 500.0, "fy": 500.0, "cx": 320.0, "cy": 180.0},
            },
            "intrinsics": {"fx": 500.0, "fy": 500.0, "cx": 320.0, "cy": 180.0},
            "grid": dict(GRID),
            "depth_config": asdict(self.depth),
            "frames_sent": 0,
            "fps": 0.0,
            "subscribers": self.frames.subscriber_count,
            "preview_subscribers": self.preview.subscriber_count,
        }

    def hello(self):
        return {"type": "hello", "protocol": 1, **self.status()}

    def health(self):
        return self.status()

    def set_depth_config(self, *, confidence=None, median=None, speckle=None):
        self.depth = normalize_depth_config(
            confidence=self.depth.confidence if confidence is None else confidence,
            median=self.depth.median if median is None else median,
            speckle=self.depth.speckle if speckle is None else speckle,
        )
        return self.depth

    def request_reconnect(self):
        self.reconnects += 1
        self.state = "reconnecting"


class ServerTest(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.capture = FakeCapture()
        self.client = TestClient(TestServer(create_app(self.capture)))
        await self.client.start_server()

    async def asyncTearDown(self):
        await self.client.close()

    async def settle(self):
        await asyncio.sleep(0.05)

    async def connect(self):
        ws = await self.client.ws_connect("/ws")
        msg = await asyncio.wait_for(ws.receive(), 2)
        self.assertEqual(msg.type, web.WSMsgType.TEXT)
        hello = json.loads(msg.data)
        self.assertEqual(hello["type"], "hello")
        self.assertEqual(hello["protocol"], 1)
        self.assertEqual(hello["state"], "running")
        return ws, hello

    async def test_hello(self):
        ws, hello = await self.connect()
        self.assertEqual(hello["grid"], GRID)
        self.assertEqual(hello["depth_config"]["confidence"], 200)
        self.assertIsNotNone(hello["device"])
        await ws.close()

    async def test_no_packets_before_enable(self):
        ws, _ = await self.connect()
        self.capture.frames.publish(b"early")
        with self.assertRaises(asyncio.TimeoutError):
            await asyncio.wait_for(ws.receive(), 0.2)
        await ws.close()

    async def test_enable_streams_and_disable_stops(self):
        ws, _ = await self.connect()
        await ws.send_json({"type": "enable", "value": True})
        await self.settle()
        self.assertEqual(self.capture.frames.subscriber_count, 1)
        self.capture.frames.publish(b"packet-1")
        msg = await asyncio.wait_for(ws.receive(), 2)
        self.assertEqual(msg.type, web.WSMsgType.BINARY)
        self.assertEqual(msg.data, b"packet-1")

        await ws.send_json({"type": "enable", "value": False})
        await self.settle()
        self.assertEqual(self.capture.frames.subscriber_count, 0)
        self.capture.frames.publish(b"packet-2")
        with self.assertRaises(asyncio.TimeoutError):
            await asyncio.wait_for(ws.receive(), 0.2)
        await ws.close()

    async def test_non_bool_enable_is_ignored(self):
        ws, _ = await self.connect()
        await ws.send_json({"type": "enable", "value": "yes"})
        await self.settle()
        self.assertEqual(self.capture.frames.subscriber_count, 0)
        await ws.close()

    async def test_invalid_payloads_do_not_close(self):
        ws, _ = await self.connect()
        await ws.send_str("{not json")
        await ws.send_str("[1, 2, 3]")
        await ws.send_str(json.dumps({"type": "nope"}))
        await ws.send_json({"type": "enable", "value": True})
        await self.settle()
        self.capture.frames.publish(b"still-alive")
        msg = await asyncio.wait_for(ws.receive(), 2)
        self.assertEqual(msg.data, b"still-alive")
        await ws.close()

    async def test_depth_config_merges_and_clamps(self):
        ws, _ = await self.connect()
        await ws.send_json({"type": "depth_config", "confidence": 999})
        await self.settle()
        self.assertEqual(self.capture.depth.confidence, 255)
        self.assertEqual(self.capture.depth.median, "KERNEL_7x7")

        await ws.send_json({"type": "depth_config", "median": "MEDIAN_OFF"})
        await self.settle()
        self.assertEqual(self.capture.depth.confidence, 255)
        self.assertEqual(self.capture.depth.median, "MEDIAN_OFF")

        await ws.send_json({"type": "depth_config", "speckle": True, "confidence": "x"})
        await self.settle()
        self.assertEqual(self.capture.depth.confidence, 200)
        self.assertTrue(self.capture.depth.speckle)
        await ws.close()

    async def test_reconnect(self):
        ws, _ = await self.connect()
        await ws.send_json({"type": "reconnect"})
        await self.settle()
        self.assertEqual(self.capture.reconnects, 1)
        await ws.close()

    async def test_foreign_origin_is_rejected(self):
        with self.assertRaises(client_exceptions.WSServerHandshakeError) as caught:
            await self.client.ws_connect("/ws", headers={"Origin": "http://evil.example"})
        self.assertEqual(caught.exception.status, 403)

    async def test_same_origin_is_accepted(self):
        origin = f"http://{self.client.server.host}:{self.client.server.port}"
        ws = await self.client.ws_connect("/ws", headers={"Origin": origin})
        msg = await asyncio.wait_for(ws.receive(), 2)
        self.assertEqual(msg.type, web.WSMsgType.TEXT)
        await ws.close()

    async def test_healthz(self):
        resp = await self.client.get("/healthz")
        self.assertEqual(resp.status, 200)
        self.assertEqual(resp.headers["Cache-Control"], "no-store")
        body = await resp.json()
        self.assertEqual(body["state"], "running")
        self.assertEqual(body["grid"], GRID)
        self.assertIn("depth_config", body)
        self.assertIn("preview_subscribers", body)

    async def test_static_files(self):
        for path in ("/", "/app.js", "/style.css"):
            resp = await self.client.get(path)
            self.assertEqual(resp.status, 200, path)
            self.assertEqual(resp.headers["Cache-Control"], "no-cache", path)
            await resp.read()

    async def test_preview_stream_frames(self):
        resp = await self.client.get("/preview.mjpg")
        self.assertEqual(resp.status, 200)
        self.assertEqual(
            resp.headers["Content-Type"], "multipart/x-mixed-replace; boundary=frame"
        )
        await asyncio.sleep(0.05)
        self.assertEqual(self.capture.preview.subscriber_count, 1)
        self.capture.preview.publish(b"\xff\xd8jpeg\xff\xd9")
        chunk = await asyncio.wait_for(resp.content.readuntil(b"\r\n\r\n"), 2)
        self.assertIn(b"--frame", chunk)
        self.assertIn(b"Content-Length: 8", chunk)
        body = await asyncio.wait_for(resp.content.readexactly(8), 2)
        self.assertEqual(body, b"\xff\xd8jpeg\xff\xd9")
        resp.close()
        await asyncio.sleep(0.05)
        self.assertEqual(self.capture.preview.subscriber_count, 0)


if __name__ == "__main__":
    unittest.main()
