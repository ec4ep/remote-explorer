#!/usr/bin/env python3
"""Spike P1.1 (throwaway): measure a WSS path to echo_server.py, normally through the corporate proxy.

Opens the URL, optionally measures download/upload throughput, checks one echo, then sends a ping
every --interval seconds until --duration ends, reconnecting after each drop. Prints one line per
event plus a summary; --json writes raw results. Logs show only scheme://host:port, never the
secret path.

--upload-bytes sends random bytes out to the server: run it only with the owner's approval (CLAUDE.md).

API checked against the installed websockets 16.1.1 source (asyncio/client.py, proxy.py):
https://websockets.readthedocs.io/en/stable/reference/asyncio/client.html
https://websockets.readthedocs.io/en/stable/topics/proxies.html
"""
import argparse
import asyncio
import hashlib
import json
import os
import re
import ssl
import statistics
import sys
import time
from datetime import datetime, timezone

from websockets.asyncio.client import connect
from websockets.exceptions import InvalidProxyStatus
from websockets.proxy import get_proxy
from websockets.uri import parse_uri

CHUNK = 64 * 1024


def now():
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def say(msg):
    print(f"{now()} {msg}", flush=True)


def tls_context(cert):
    if cert is None:
        return ssl.create_default_context()
    # Self-signed relay: trust only this certificate. It is addressed by IP, so skip the name check.
    ctx = ssl.create_default_context(cafile=cert)
    ctx.check_hostname = False
    return ctx


async def echo_roundtrip(ws):
    token, started = f"echo-{time.time_ns()}", time.monotonic()
    await ws.send(token)
    while await asyncio.wait_for(ws.recv(), 10) != token:
        pass  # public echo servers may send a greeting first
    return time.monotonic() - started


async def transfer(ws, kind, n):
    started = time.monotonic()
    await ws.send(f"{kind}:{n}")
    if kind == "ul":
        payload, left = os.urandom(CHUNK), n
        while left > 0:
            await ws.send(payload[: min(CHUNK, left)])
            left -= min(CHUNK, left)
    got = 0
    while True:
        msg = await asyncio.wait_for(ws.recv(), 60)
        if isinstance(msg, bytes):
            got += len(msg)
        elif msg.startswith(f"{kind}-done:"):
            break
        elif msg.startswith("error:"):
            raise RuntimeError(msg)
    secs = time.monotonic() - started
    nbytes = n if kind == "ul" else got
    result = {"bytes": nbytes, "seconds": round(secs, 2), "mbit_s": round(nbytes * 8 / secs / 1e6, 2)}
    say(f"{kind} {nbytes} bytes in {result['seconds']} s = {result['mbit_s']} Mbit/s")
    return result


async def session(args, ctx, proxy, results, deadline):
    started = time.monotonic()
    rec = {"start": now(), "open_s": None, "pings": 0, "pongs": 0, "rtt_ms": []}
    results["sessions"].append(rec)
    try:
        async with connect(args.url, ssl=ctx, proxy=proxy, compression=None, ping_interval=None,
                           open_timeout=args.open_timeout) as ws:
            rec["open_s"] = round(time.monotonic() - started, 3)
            tls = ws.transport.get_extra_info("ssl_object")
            rec["cert_sha256"] = hashlib.sha256(tls.getpeercert(binary_form=True)).hexdigest()
            say(f"open in {rec['open_s']} s, {tls.version()} {tls.cipher()[0]}, cert sha256 {rec['cert_sha256']}")
            if args.download_bytes and results["download"] is None:
                results["download"] = await transfer(ws, "dl", args.download_bytes)
            if args.upload_bytes and results["upload"] is None:
                results["upload"] = await transfer(ws, "ul", args.upload_bytes)
            say(f"echo ok in {await echo_roundtrip(ws) * 1000:.0f} ms")
            while deadline - time.monotonic() > args.interval:
                await asyncio.sleep(args.interval)
                rec["pings"] += 1
                if args.heartbeat == "text":
                    latency = await echo_roundtrip(ws)
                else:
                    latency = await asyncio.wait_for(await ws.ping(), args.pong_timeout)
                rec["pongs"] += 1
                rec["rtt_ms"].append(round(latency * 1000, 1))
                if args.verbose or rec["pongs"] % 15 == 0:
                    say(f"alive {time.monotonic() - started:.0f} s, ping #{rec['pings']} rtt {latency * 1000:.0f} ms")
            rec["reason"] = "duration reached"
    except InvalidProxyStatus as e:
        r = e.response
        rec["reason"] = f"proxy refused CONNECT: HTTP {r.status_code} {r.reason_phrase}"
        rec["proxy_headers"] = {k: v for k, v in r.headers.raw_items()
                                if k.lower() in ("via", "server", "x-squid-error", "content-type")}
        rec["proxy_body_excerpt"] = (r.body or b"")[:300].decode("utf-8", "replace")
    except Exception as e:  # a measurement tool records every failure and carries on
        rec["reason"] = f"{type(e).__name__}: {e}"
    rec["end"], rec["lifetime_s"] = now(), round(time.monotonic() - started, 1)
    say(f"session end after {rec['lifetime_s']} s: {rec['reason']}")


async def run(args):
    if args.direct:
        proxy = None
    else:
        proxy = args.proxy or get_proxy(parse_uri(args.url))  # what websockets itself would pick from env
    target = re.sub(r"^(wss?://[^/]+).*$", r"\1", args.url)
    shown_proxy = re.sub(r"://[^@/]*@", "://***@", proxy) if proxy else "none (direct)"
    say(f"target {target}, proxy {shown_proxy}, {args.heartbeat} heartbeat every {args.interval} s, duration {args.duration} s")
    results = {"target": target, "proxy": shown_proxy, "heartbeat": args.heartbeat, "interval_s": args.interval,
               "duration_s": args.duration, "started": now(), "sessions": [], "download": None, "upload": None}
    ctx = tls_context(args.cert)
    deadline = time.monotonic() + args.duration
    while True:
        await session(args, ctx, proxy, results, deadline)
        if time.monotonic() >= deadline - args.interval or args.no_reconnect:
            break
        await asyncio.sleep(5)
    return results


def summarize(results):
    sessions = results["sessions"]
    rtts = [r for s in sessions for r in s["rtt_ms"]]
    drops = [s for s in sessions if s.get("reason") != "duration reached"]
    summary = {
        "sessions": len(sessions),
        "drops": len(drops),
        "pings": sum(s["pings"] for s in sessions),
        "pongs": sum(s["pongs"] for s in sessions),
        "longest_session_s": max(s["lifetime_s"] for s in sessions),
        "rtt_ms_min_median_max": [min(rtts), round(statistics.median(rtts), 1), max(rtts)] if rtts else None,
    }
    results["summary"] = summary
    say("SUMMARY " + " ".join(f"{k}={v}" for k, v in summary.items()))
    return not drops


def main():
    ap = argparse.ArgumentParser(description="Throwaway WSS path measurement for the P1.1 relay spike")
    ap.add_argument("url", help="wss://<host>:<port>/<secret path>")
    route = ap.add_mutually_exclusive_group()
    route.add_argument("--proxy", help="explicit proxy URL (default: https_proxy/HTTPS_PROXY, honouring no_proxy)")
    route.add_argument("--direct", action="store_true", help="never use a proxy")
    ap.add_argument("--cert", help="trust only this PEM certificate (the relay's self-signed cert)")
    ap.add_argument("--interval", type=float, default=20, help="seconds between heartbeats (default 20)")
    ap.add_argument("--heartbeat", choices=["ping", "text"], default="ping",
                    help="ping frames, or small text messages echoed back (activity for servers that ignore pings)")
    ap.add_argument("--duration", type=float, default=60, help="total seconds to keep the path alive (default 60)")
    ap.add_argument("--pong-timeout", type=float, default=10)
    ap.add_argument("--open-timeout", type=float, default=20)
    ap.add_argument("--download-bytes", type=int, default=0)
    ap.add_argument("--upload-bytes", type=int, default=0, help="needs the owner's approval when the server is on the Internet")
    ap.add_argument("--no-reconnect", action="store_true")
    ap.add_argument("--verbose", action="store_true", help="print every ping instead of every 15th")
    ap.add_argument("--json", help="write raw results to this file")
    args = ap.parse_args()
    results = asyncio.run(run(args))
    ok = summarize(results)
    if args.json:
        with open(args.json, "w") as f:
            json.dump(results, f, indent=2)
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
