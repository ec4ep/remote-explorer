#!/usr/bin/env python3
"""Spike P1.1 (throwaway): WSS echo server for measuring the relay path through the corporate proxy.

Protocol on one connection:
  text "dl:<n>"  -> server sends <n> random bytes as binary frames, then text "dl-done:<n>"
  text "ul:<n>"  -> server reads binary frames until <n> bytes arrived, then text "ul-done:<n>"
  anything else  -> echoed back
Only the secret path is served (404 otherwise), so a scanner cannot pull bandwidth from the VM.
Keepalive and compression are off: the client drives heartbeats, and deflate would skew throughput.

API checked against the installed websockets 16.1.1 source (websockets/asyncio/server.py):
https://websockets.readthedocs.io/en/stable/reference/asyncio/server.html
"""
import argparse
import asyncio
import http
import logging
import os
import secrets
import ssl
import time

from websockets.asyncio.server import serve

CHUNK = 64 * 1024
MAX_TRANSFER = 256 * 1024 * 1024
PAYLOAD = os.urandom(CHUNK)
log = logging.getLogger("relay-echo")


def parse_size(text):
    n = int(text)
    if not 0 < n <= MAX_TRANSFER:
        raise ValueError(f"size must be in 1..{MAX_TRANSFER}")
    return n


async def handler(ws):
    peer = ws.remote_address[0] if ws.remote_address else "?"
    started, sent, received = time.monotonic(), 0, 0
    log.info("open peer=%s", peer)
    try:
        async for msg in ws:
            if isinstance(msg, str) and msg.startswith(("dl:", "ul:")):
                try:
                    n = parse_size(msg[3:])
                except ValueError as e:
                    await ws.send(f"error:{e}")
                    continue
                if msg.startswith("dl:"):
                    left = n
                    while left > 0:
                        await ws.send(PAYLOAD[: min(CHUNK, left)])
                        left -= min(CHUNK, left)
                    sent += n
                    await ws.send(f"dl-done:{n}")
                else:
                    got = 0
                    while got < n:
                        data = await ws.recv()
                        if isinstance(data, str):
                            break
                        got += len(data)
                    received += got
                    await ws.send(f"ul-done:{got}")
            else:
                await ws.send(msg)
    finally:
        log.info("close peer=%s after=%.0fs code=%s sent=%d received=%d",
                 peer, time.monotonic() - started, ws.close_code, sent, received)


async def run(args, path):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version = ssl.TLSVersion.TLSv1_2
    ctx.load_cert_chain(args.cert, args.key)

    def check_path(connection, request):
        if request.path != path:
            return connection.respond(http.HTTPStatus.NOT_FOUND, "not found\n")
        return None

    servers = [
        await serve(handler, args.host, port, ssl=ctx, process_request=check_path,
                    compression=None, ping_interval=None, server_header=None)
        for port in args.port
    ]
    log.info("listening on ports %s, path %s", args.port, path)
    await asyncio.gather(*(s.serve_forever() for s in servers))


def main():
    ap = argparse.ArgumentParser(description="Throwaway WSS echo server for the P1.1 relay spike")
    ap.add_argument("--cert", required=True, help="PEM certificate (self-signed is fine)")
    ap.add_argument("--key", required=True, help="PEM private key")
    ap.add_argument("--host", default=None, help="bind address (default: all interfaces)")
    ap.add_argument("--port", type=int, action="append", required=True,
                    help="repeat for several ports, e.g. --port 443 --port 8443")
    ap.add_argument("--path", default=None, help="secret URL path; generated and printed if omitted")
    args = ap.parse_args()
    logging.basicConfig(format="%(asctime)s %(message)s", level=logging.INFO)
    path = args.path or "/" + secrets.token_urlsafe(16)
    try:
        asyncio.run(run(args, path))
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
