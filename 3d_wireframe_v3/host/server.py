"""aiohttp server: WebSocket packet stream, MJPEG preview, health, static page."""

import asyncio
import contextlib
import json
import os
from pathlib import Path
from urllib.parse import urlsplit

from aiohttp import web

STATIC = Path(__file__).parent / "static"
PROJECT = "3d_wireframe_v3"


def build_info(commit=None):
    """Return the running project name and commit hash."""
    if commit is None:
        commit = os.environ.get("OAK3D_COMMIT", "")
    commit = commit.strip() if isinstance(commit, str) else ""
    return {"project": PROJECT, "commit": commit or "unknown"}


BUILD = build_info()


def _with_build(payload):
    body = dict(payload)
    body["build"] = BUILD
    return body


def _origin_ok(origin, host):
    """Allow non-browser clients and same-origin browsers; reject everyone else."""
    if origin is None:
        return True
    try:
        parts = urlsplit(origin)
    except ValueError:
        return False
    if parts.scheme not in ("http", "https"):
        return False
    return parts.netloc.lower() == (host or "").lower()


def _log(message):
    print(message, flush=True)


def create_app(capture):
    app = web.Application()

    async def websocket_handler(request):
        if not _origin_ok(request.headers.get("Origin"), request.host):
            return web.Response(status=403, text="forbidden origin\n")
        ws = web.WebSocketResponse(heartbeat=30)
        await ws.prepare(request)
        await ws.send_str(json.dumps(_with_build(capture.hello())))

        frame_q = None
        sender = None

        async def send_frames(q):
            try:
                while True:
                    packet = await q.get()
                    await ws.send_bytes(packet)
            except asyncio.CancelledError:
                raise
            except Exception:
                await ws.close()

        async def stop_sender():
            nonlocal frame_q, sender
            if frame_q is not None:
                capture.frames.unsubscribe(frame_q)
                frame_q = None
            if sender is not None:
                task = sender
                sender = None
                task.cancel()
                with contextlib.suppress(asyncio.CancelledError, Exception):
                    await task

        try:
            async for msg in ws:
                if msg.type is not web.WSMsgType.TEXT:
                    continue
                try:
                    command = json.loads(msg.data)
                except (TypeError, ValueError):
                    _log(f"ws: invalid message {msg.data[:80]!r}")
                    continue
                if not isinstance(command, dict):
                    _log(f"ws: non-object message {msg.data[:80]!r}")
                    continue
                kind = command.get("type")
                if kind == "enable":
                    value = command.get("value")
                    if not isinstance(value, bool):
                        _log("ws: enable without a bool value")
                    elif value and frame_q is None:
                        frame_q = capture.frames.subscribe()
                        sender = asyncio.create_task(send_frames(frame_q))
                    elif not value and frame_q is not None:
                        await stop_sender()
                elif kind == "depth_config":
                    capture.set_depth_config(
                        confidence=command.get("confidence"),
                        median=command.get("median"),
                        speckle=command.get("speckle"),
                        temporal=command.get("temporal"),
                        spatial=command.get("spatial"),
                    )
                elif kind == "stabilization_config":
                    capture.set_stabilization_config(
                        validity_hold=command.get("validity_hold"),
                    )
                elif kind == "reconnect":
                    capture.request_reconnect()
                else:
                    _log(f"ws: unknown message type {kind!r}")
        finally:
            await stop_sender()
        return ws

    async def preview_handler(request):
        resp = web.StreamResponse(
            headers={
                "Content-Type": "multipart/x-mixed-replace; boundary=frame",
                "Cache-Control": "no-store",
            }
        )
        await resp.prepare(request)
        q = capture.preview.subscribe()
        try:
            while True:
                jpg = await q.get()
                head = (
                    b"--frame\r\nContent-Type: image/jpeg\r\nContent-Length: "
                    + str(len(jpg)).encode("ascii")
                    + b"\r\n\r\n"
                )
                await resp.write(head)
                await resp.write(jpg)
                await resp.write(b"\r\n")
                await resp.drain()
        except (ConnectionResetError, asyncio.CancelledError):
            pass
        finally:
            capture.preview.unsubscribe(q)
            with contextlib.suppress(Exception):
                await resp.write_eof()
        return resp

    async def health_handler(request):
        return web.json_response(
            _with_build(capture.health()), headers={"Cache-Control": "no-store"}
        )

    def static_handler(name):
        async def handler(request):
            return web.FileResponse(
                STATIC / name, headers={"Cache-Control": "no-cache"}
            )

        return handler

    app.router.add_get("/ws", websocket_handler)
    app.router.add_get("/preview.mjpg", preview_handler)
    app.router.add_get("/healthz", health_handler)
    app.router.add_get("/", static_handler("index.html"))
    app.router.add_get("/app.js", static_handler("app.js"))
    app.router.add_get("/style.css", static_handler("style.css"))
    return app
