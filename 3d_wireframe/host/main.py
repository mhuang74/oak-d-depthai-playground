#!/usr/bin/env python3
"""Serve the OAK-D-IoT 3D wireframe page and capture service."""

import argparse
import asyncio

from aiohttp import web

from capture import CaptureService
from server import create_app


def _port(value):
    port = int(value)
    if not 1 <= port <= 65535:
        raise argparse.ArgumentTypeError("port must be within 1..65535")
    return port


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default="0.0.0.0", help="bind address (default 0.0.0.0)")
    parser.add_argument(
        "--port", type=_port, default=8081, help="TCP port (default 8081)"
    )
    parser.add_argument(
        "--fps", type=int, default=15, help="capture FPS, clamped to 1..60 (default 15)"
    )
    args = parser.parse_args()
    fps = min(60, max(1, args.fps))

    capture = CaptureService(fps)
    app = create_app(capture)

    async def on_startup(_app):
        capture.start(asyncio.get_running_loop())

    async def on_cleanup(_app):
        capture.stop()

    app.on_startup.append(on_startup)
    app.on_cleanup.append(on_cleanup)

    print(f"HTTP: http://{args.host}:{args.port}", flush=True)
    if args.host not in ("127.0.0.1", "::1"):
        print(
            "WARNING: listening on all interfaces; the page has no authentication; "
            "expose only on a trusted network (Tailscale)",
            flush=True,
        )
    web.run_app(app, host=args.host, port=args.port)


if __name__ == "__main__":
    main()
