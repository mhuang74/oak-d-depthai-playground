"""Server tests: hub semantics, WebSocket protocol, origin check, static routes."""

import asyncio
import json
import os
import unittest
from dataclasses import asdict
from unittest.mock import patch

from aiohttp import client_exceptions, web
from aiohttp.test_utils import TestClient, TestServer

from capture import (
    GRID,
    CaptureService,
    LatestHub,
    StabilizationConfig,
    merge_depth_config,
    merge_stabilization,
    normalize_depth_config,
    normalize_validity_hold,
)
from pipeline import PERSISTENCY_MAP
from server import PROJECT, build_info, create_app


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


class BuildInfoTest(unittest.TestCase):
    def test_project_and_env_commit(self):
        with patch.dict(os.environ, {"OAK3D_COMMIT": " abc123 "}, clear=False):
            self.assertEqual(
                build_info(),
                {"project": PROJECT, "commit": "abc123"},
            )

    def test_missing_env_commit_is_unknown(self):
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(
                build_info(),
                {"project": PROJECT, "commit": "unknown"},
            )


class CaptureServiceConfigTest(unittest.TestCase):
    def test_hello_protocol_and_stabilization_config(self):
        capture = CaptureService()
        hello = capture.hello()
        self.assertEqual(hello["protocol"], 2)
        self.assertEqual(hello["stabilization"], {"validity_hold": 2})
        self.assertEqual(hello["grid"], GRID)

        updated = capture.set_stabilization_config(validity_hold=4)
        self.assertEqual(updated.validity_hold, 4)
        self.assertEqual(
            capture.hello()["stabilization"], {"validity_hold": 4}
        )
        kept = capture.set_stabilization_config(validity_hold=None)
        self.assertEqual(kept.validity_hold, 4)
        malformed = capture.set_stabilization_config(validity_hold="bad")
        self.assertEqual(malformed.validity_hold, 2)


class FakeCapture:
    def __init__(self):
        loop = asyncio.get_running_loop()
        self.frames = LatestHub(loop, 1)
        self.preview = LatestHub(loop, 1)
        self.depth = normalize_depth_config()
        self.stabilization = StabilizationConfig()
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
                "depthai": "3.13.0",
                "cameras": ["CAM_A", "CAM_B", "CAM_C"],
                "intrinsics": {"fx": 500.0, "fy": 500.0, "cx": 320.0, "cy": 180.0},
            },
            "intrinsics": {"fx": 500.0, "fy": 500.0, "cx": 320.0, "cy": 180.0},
            "grid": dict(GRID),
            "depth_config": asdict(self.depth),
            "stabilization": asdict(self.stabilization),
            "frames_sent": 0,
            "fps": 0.0,
            "subscribers": self.frames.subscriber_count,
            "preview_subscribers": self.preview.subscriber_count,
        }

    def hello(self):
        return {"type": "hello", "protocol": 2, **self.status()}

    def health(self):
        return self.status()

    def set_depth_config(
        self,
        *,
        confidence=None,
        median=None,
        speckle=None,
        temporal=None,
        spatial=None,
    ):
        self.depth = merge_depth_config(
            self.depth,
            confidence=confidence,
            median=median,
            speckle=speckle,
            temporal=temporal,
            spatial=spatial,
        )
        return self.depth

    def set_stabilization_config(self, *, validity_hold=None):
        self.stabilization = merge_stabilization(
            self.stabilization, validity_hold
        )
        return self.stabilization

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
        self.assertEqual(hello["protocol"], 2)
        self.assertEqual(hello["state"], "running")
        return ws, hello

    def assert_default_depth_config(self, cfg):
        self.assertEqual(cfg["confidence"], 200)
        self.assertEqual(cfg["median"], "KERNEL_7x7")
        self.assertIs(cfg["speckle"], True)
        self.assertEqual(
            cfg["temporal"],
            {
                "enabled": True,
                "persistency": "VALID_2_IN_LAST_4",
                "alpha": 0.4,
                "delta": 0,
            },
        )
        self.assertEqual(
            cfg["spatial"],
            {
                "enabled": False,
                "hole_filling_radius": 2,
                "alpha": 0.5,
                "delta": 0,
                "num_iterations": 1,
            },
        )

    async def test_hello(self):
        ws, hello = await self.connect()
        self.assertEqual(hello["grid"], GRID)
        self.assert_default_depth_config(hello["depth_config"])
        self.assertEqual(hello["stabilization"], {"validity_hold": 2})
        self.assertEqual(hello["build"]["project"], PROJECT)
        self.assertTrue(hello["build"]["commit"])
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

        await ws.send_json({"type": "depth_config", "speckle": False, "confidence": "x"})
        await self.settle()
        self.assertEqual(self.capture.depth.confidence, 200)
        self.assertFalse(self.capture.depth.speckle)
        await ws.close()

    async def test_depth_config_nested_partial_null_and_malformed(self):
        ws, _ = await self.connect()

        # Partial nested update preserves omitted nested fields.
        await ws.send_json(
            {
                "type": "depth_config",
                "temporal": {"enabled": False, "persistency": "VALID_1_IN_LAST_8"},
            }
        )
        await self.settle()
        self.assertFalse(self.capture.depth.temporal.enabled)
        self.assertEqual(self.capture.depth.temporal.persistency, "VALID_1_IN_LAST_8")
        self.assertEqual(self.capture.depth.temporal.alpha, 0.4)
        self.assertEqual(self.capture.depth.temporal.delta, 0)
        self.assertFalse(self.capture.depth.spatial.enabled)

        # Explicit JSON null preserves the current value.
        await ws.send_json(
            {
                "type": "depth_config",
                "confidence": None,
                "speckle": None,
                "temporal": {"persistency": None, "alpha": None},
            }
        )
        await self.settle()
        self.assertEqual(self.capture.depth.confidence, 200)
        self.assertTrue(self.capture.depth.speckle)
        self.assertFalse(self.capture.depth.temporal.enabled)
        self.assertEqual(self.capture.depth.temporal.persistency, "VALID_1_IN_LAST_8")
        self.assertEqual(self.capture.depth.temporal.alpha, 0.4)

        # Clamping boundaries and truncation.
        await ws.send_json(
            {
                "type": "depth_config",
                "temporal": {"alpha": 9.0, "delta": 999.7},
                "spatial": {
                    "enabled": True,
                    "hole_filling_radius": 99.8,
                    "alpha": 0.01,
                    "delta": -4,
                    "num_iterations": 99,
                },
            }
        )
        await self.settle()
        self.assertEqual(self.capture.depth.temporal.alpha, 1.0)
        self.assertEqual(self.capture.depth.temporal.delta, 100)
        self.assertTrue(self.capture.depth.spatial.enabled)
        self.assertEqual(self.capture.depth.spatial.hole_filling_radius, 5)
        self.assertEqual(self.capture.depth.spatial.alpha, 0.1)
        self.assertEqual(self.capture.depth.spatial.delta, 0)
        self.assertEqual(self.capture.depth.spatial.num_iterations, 5)

        # PERSISTENCY_INDEFINITELY is rejected and normalized to the default.
        await ws.send_json(
            {
                "type": "depth_config",
                "temporal": {"persistency": "PERSISTENCY_INDEFINITELY"},
            }
        )
        await self.settle()
        self.assertEqual(self.capture.depth.temporal.persistency, "VALID_2_IN_LAST_4")

        # Malformed nested values normalize to documented defaults, keeping the socket alive.
        await ws.send_json(
            {
                "type": "depth_config",
                "confidence": "high",
                "median": 7,
                "speckle": "yes",
                "temporal": "nope",
                "spatial": [1, 2],
            }
        )
        await self.settle()
        self.assertEqual(self.capture.depth.confidence, 200)
        self.assertEqual(self.capture.depth.median, "KERNEL_7x7")
        self.assertTrue(self.capture.depth.speckle)
        self.assertEqual(self.capture.depth.temporal.enabled, True)
        self.assertEqual(self.capture.depth.temporal.persistency, "VALID_2_IN_LAST_4")
        self.assertEqual(self.capture.depth.temporal.alpha, 0.4)
        self.assertEqual(self.capture.depth.temporal.delta, 0)
        self.assertEqual(self.capture.depth.spatial.enabled, False)
        self.assertEqual(self.capture.depth.spatial.hole_filling_radius, 2)
        self.assertEqual(self.capture.depth.spatial.alpha, 0.5)
        self.assertEqual(self.capture.depth.spatial.delta, 0)
        self.assertEqual(self.capture.depth.spatial.num_iterations, 1)

        # A malformed nested field normalizes to its default while siblings merge.
        await ws.send_json(
            {
                "type": "depth_config",
                "spatial": {"enabled": True, "alpha": "bad", "num_iterations": None},
            }
        )
        await self.settle()
        self.assertTrue(self.capture.depth.spatial.enabled)
        self.assertEqual(self.capture.depth.spatial.alpha, 0.5)
        self.assertEqual(self.capture.depth.spatial.num_iterations, 1)

        await ws.send_json({"type": "enable", "value": True})
        await self.settle()
        self.capture.frames.publish(b"alive")
        msg = await asyncio.wait_for(ws.receive(), 2)
        self.assertEqual(msg.data, b"alive")
        await ws.close()

    async def test_depth_config_nested_round_trip_hello_and_healthz(self):
        ws, _ = await self.connect()
        await ws.send_json(
            {
                "type": "depth_config",
                "confidence": 160,
                "median": "KERNEL_5x5",
                "speckle": True,
                "temporal": {
                    "enabled": False,
                    "persistency": "VALID_2_OUT_OF_8",
                    "alpha": 0.75,
                    "delta": 10,
                },
                "spatial": {
                    "enabled": True,
                    "hole_filling_radius": 4,
                    "alpha": 0.3,
                    "delta": 20,
                    "num_iterations": 3,
                },
            }
        )
        await self.settle()
        expected = {
            "confidence": 160,
            "median": "KERNEL_5x5",
            "speckle": True,
            "temporal": {
                "enabled": False,
                "persistency": "VALID_2_OUT_OF_8",
                "alpha": 0.75,
                "delta": 10,
            },
            "spatial": {
                "enabled": True,
                "hole_filling_radius": 4,
                "alpha": 0.3,
                "delta": 20,
                "num_iterations": 3,
            },
        }
        await ws.close()

        resp = await self.client.get("/healthz")
        self.assertEqual(resp.status, 200)
        health = await resp.json()
        self.assertEqual(health["depth_config"], expected)

        fresh, hello = await self.connect()
        self.assertEqual(hello["depth_config"], expected)
        await fresh.close()

    async def test_stabilization_config_updates_status_and_hello(self):
        ws, _ = await self.connect()
        await ws.send_json({"type": "stabilization_config", "validity_hold": 4})
        await self.settle()
        self.assertEqual(self.capture.stabilization.validity_hold, 4)

        await ws.send_json({"type": "stabilization_config", "validity_hold": 9})
        await self.settle()
        self.assertEqual(self.capture.stabilization.validity_hold, 5)

        await ws.send_json({"type": "stabilization_config", "validity_hold": 2.5})
        await self.settle()
        self.assertEqual(self.capture.stabilization.validity_hold, 3)

        await ws.send_json({"type": "stabilization_config", "validity_hold": "bogus"})
        await self.settle()
        self.assertEqual(self.capture.stabilization.validity_hold, 2)

        await ws.send_json({"type": "stabilization_config", "validity_hold": 4})
        await self.settle()
        self.assertEqual(self.capture.stabilization.validity_hold, 4)
        await ws.send_json({"type": "stabilization_config"})
        await self.settle()
        self.assertEqual(self.capture.stabilization.validity_hold, 4)
        await ws.send_json(
            {"type": "stabilization_config", "validity_hold": None}
        )
        await self.settle()
        self.assertEqual(self.capture.stabilization.validity_hold, 4)
        await ws.close()

        resp = await self.client.get("/healthz")
        health = await resp.json()
        self.assertEqual(health["stabilization"], {"validity_hold": 4})
        fresh, hello = await self.connect()
        self.assertEqual(hello["protocol"], 2)
        self.assertEqual(hello["stabilization"], {"validity_hold": 4})
        await fresh.close()

    def test_normalize_validity_hold_boundaries(self):
        self.assertEqual(normalize_validity_hold(None), 2)
        self.assertEqual(normalize_validity_hold("bogus"), 2)
        self.assertEqual(normalize_validity_hold(True), 2)
        self.assertEqual(normalize_validity_hold(-2), 0)
        self.assertEqual(normalize_validity_hold(0.4), 0)
        self.assertEqual(normalize_validity_hold(0.5), 1)
        self.assertEqual(normalize_validity_hold(2.4), 2)
        self.assertEqual(normalize_validity_hold(2.5), 3)
        self.assertEqual(normalize_validity_hold(9), 5)
        self.assertEqual(normalize_validity_hold(float("nan")), 2)

    async def test_normalize_depth_config_defaults_and_boundaries(self):
        cfg = normalize_depth_config()
        self.assertEqual(cfg.confidence, 200)
        self.assertEqual(cfg.median, "KERNEL_7x7")
        self.assertIs(cfg.speckle, True)
        self.assertEqual(
            (cfg.temporal.enabled, cfg.temporal.persistency, cfg.temporal.alpha, cfg.temporal.delta),
            (True, "VALID_2_IN_LAST_4", 0.4, 0),
        )
        self.assertEqual(
            (
                cfg.spatial.enabled,
                cfg.spatial.hole_filling_radius,
                cfg.spatial.alpha,
                cfg.spatial.delta,
                cfg.spatial.num_iterations,
            ),
            (False, 2, 0.5, 0, 1),
        )
        self.assertNotIn("PERSISTENCY_INDEFINITELY", PERSISTENCY_MAP)
        self.assertEqual(len(PERSISTENCY_MAP), 8)

        clamped = normalize_depth_config(
            confidence=-5,
            median="bogus",
            speckle="yes",
            temporal={
                "enabled": "no",
                "persistency": "PERSISTENCY_INDEFINITELY",
                "alpha": 0.05,
                "delta": 150,
            },
            spatial={
                "enabled": "yes",
                "hole_filling_radius": -2,
                "alpha": 2,
                "delta": "bad",
                "num_iterations": 0,
            },
        )
        self.assertEqual(clamped.confidence, 0)
        self.assertEqual(clamped.median, "KERNEL_7x7")
        self.assertIs(clamped.speckle, True)
        self.assertTrue(clamped.temporal.enabled)
        self.assertEqual(clamped.temporal.persistency, "VALID_2_IN_LAST_4")
        self.assertEqual(clamped.temporal.alpha, 0.1)
        self.assertEqual(clamped.temporal.delta, 100)
        self.assertIs(clamped.spatial.enabled, False)
        self.assertEqual(clamped.spatial.hole_filling_radius, 0)
        self.assertEqual(clamped.spatial.alpha, 1.0)
        self.assertEqual(clamped.spatial.delta, 0)
        self.assertEqual(clamped.spatial.num_iterations, 1)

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
        self.assert_default_depth_config(body["depth_config"])
        self.assertEqual(body["stabilization"], {"validity_hold": 2})
        self.assertEqual(body["build"]["project"], PROJECT)
        self.assertTrue(body["build"]["commit"])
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
