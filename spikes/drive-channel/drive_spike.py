#!/usr/bin/env python3
"""Spike P1.1 (throwaway): Google Drive as the channel between devices (DECISIONS D13), through the
corporate proxy. Standard library only. The proxy is passed with --proxy because shells and
systemd --user units on the 26.04 machine have no proxy variables.

Commands
  auth        OAuth device flow (client type "TVs and Limited Input devices"), scope drive.file by
              default; writes a token file (0600)
  ping        refresh the access token, then time a few small list calls
  roundtrip   token A creates a tiny file, token B polls the changes feed until it shows up. With two
              client IDs of the same Cloud project this shows whether appDataFolder / drive.file
              data is shared per project or per client
  throughput  resumable upload of random bytes (paused halfway, status queried, resumed), download,
              SHA-256 compare, delete. Sends data out: needs the owner's approval (CLAUDE.md, Q2)
  cleanup     delete every file whose name starts with cpfs-spike- that this token can see

Docs read 2026-10-02 (see docs/discovery/05-drive-channel.md):
  https://developers.google.com/identity/protocols/oauth2/limited-input-device
  https://developers.google.com/workspace/drive/api/guides/appdata
  https://developers.google.com/workspace/drive/api/guides/manage-changes
  https://developers.google.com/workspace/drive/api/guides/manage-uploads
"""
import argparse
import hashlib
import json
import os
import secrets
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import datetime, timezone

TOKEN_URL = "https://oauth2.googleapis.com/token"
DEVICE_URL = "https://oauth2.googleapis.com/device/code"
API = "https://www.googleapis.com/drive/v3"
UPLOAD = "https://www.googleapis.com/upload/drive/v3/files"
SCOPES = {
    "file": "https://www.googleapis.com/auth/drive.file",
    # Google rejects drive.appdata in the device flow ("Invalid device flow scope", seen 2026-10-02);
    # appdata needs the desktop loopback flow, which this spike does not implement.
    "appdata": "https://www.googleapis.com/auth/drive.appdata",
}
PREFIX = "cpfs-spike-"
QUANTUM = 256 * 1024  # resumable chunks must be multiples of 256 KiB, except the last one


def say(msg):
    print(f"{datetime.now(timezone.utc).strftime('%H:%M:%SZ')} {msg}", flush=True)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """Resumable uploads answer 308 Resume Incomplete; it must reach the caller, not be followed."""

    def redirect_request(self, *args, **kwargs):
        return None


def make_opener(args):
    proxies = {} if args.direct else ({"https": args.proxy} if args.proxy else None)
    proxy_handler = urllib.request.ProxyHandler(proxies)  # None means: read the environment
    return urllib.request.build_opener(proxy_handler, NoRedirect)


def call(op, method, url, *, token=None, data=None, headers=None, timeout=120, stream=False):
    req = urllib.request.Request(url, data=data, method=method, headers=dict(headers or {}))
    if token:
        req.add_header("Authorization", f"Bearer {token}")
    try:
        resp = op.open(req, timeout=timeout)
    except urllib.error.HTTPError as e:
        return e.code, e.headers, e.read()
    if stream:
        return resp.status, resp.headers, resp
    with resp:
        return resp.status, resp.headers, resp.read()


def expect(status, body, ok, what):
    if status not in ok:
        raise SystemExit(f"{what} failed: HTTP {status} {body[:300]!r}")


def form(**fields):
    return urllib.parse.urlencode(fields).encode()


def load_client(path):
    raw = json.load(open(path))
    client = raw.get("installed") or raw.get("web") or raw
    return client["client_id"], client["client_secret"]


def write_private(path, obj):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump(obj, f, indent=2)


def access_token(op, token_file):
    tok = json.load(open(token_file))
    started = time.monotonic()
    st, _, body = call(op, "POST", TOKEN_URL, data=form(
        client_id=tok["client_id"], client_secret=tok["client_secret"],
        refresh_token=tok["refresh_token"], grant_type="refresh_token"))
    expect(st, body, (200,), "token refresh")
    say(f"access token for {os.path.basename(token_file)} in {(time.monotonic() - started) * 1000:.0f} ms")
    return json.loads(body)["access_token"]


def cmd_auth(args, op):
    client_id, client_secret = load_client(args.client)
    st, _, body = call(op, "POST", DEVICE_URL, data=form(client_id=client_id, scope=SCOPES[args.scope]))
    expect(st, body, (200,), "device code request")
    dev = json.loads(body)
    say(f"OPEN {dev['verification_url']} AND ENTER CODE {dev['user_code']} (valid {dev['expires_in']} s)")
    interval, deadline = dev.get("interval", 5), time.monotonic() + dev["expires_in"]
    while time.monotonic() < deadline:
        time.sleep(interval)
        st, _, body = call(op, "POST", TOKEN_URL, data=form(
            client_id=client_id, client_secret=client_secret, device_code=dev["device_code"],
            grant_type="urn:ietf:params:oauth:grant-type:device_code"))
        reply = json.loads(body)
        if st == 200:
            write_private(args.token, {"client_id": client_id, "client_secret": client_secret,
                                       "refresh_token": reply["refresh_token"], "scope": reply.get("scope"),
                                       "created": datetime.now(timezone.utc).isoformat()})
            say(f"authorized, scopes: {reply.get('scope')}; token saved to {args.token}")
            return
        if reply.get("error") == "slow_down":
            interval += 5
        elif reply.get("error") != "authorization_pending":
            raise SystemExit(f"device flow failed: {reply}")
    raise SystemExit("device code expired before it was approved")


def create_small(op, at, name, payload, space):
    meta = {"name": name}
    if space == "appDataFolder":
        meta["parents"] = ["appDataFolder"]
    boundary = "cpfs" + secrets.token_hex(8)
    body = (f"--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{json.dumps(meta)}\r\n"
            f"--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n").encode() + payload \
        + f"\r\n--{boundary}--\r\n".encode()
    st, _, b = call(op, "POST", f"{UPLOAD}?uploadType=multipart&fields=id,name", token=at, data=body,
                    headers={"Content-Type": f"multipart/related; boundary={boundary}"})
    expect(st, b, (200,), "create")
    return json.loads(b)


def list_spike_files(op, at, space):
    query = urllib.parse.urlencode({"spaces": space, "q": f"name contains '{PREFIX}'",
                                    "fields": "files(id,name,size)", "pageSize": 100})
    st, _, b = call(op, "GET", f"{API}/files?{query}", token=at)
    expect(st, b, (200,), "list")
    return json.loads(b)["files"]


def delete(op, at, file_id):
    st, _, b = call(op, "DELETE", f"{API}/files/{file_id}", token=at)
    expect(st, b, (204,), "delete")


def cmd_ping(args, op):
    at = access_token(op, args.token)
    times = []
    for _ in range(args.count):
        started = time.monotonic()
        list_spike_files(op, at, args.space)
        times.append((time.monotonic() - started) * 1000)
    say(f"files.list x{args.count} ms min/median/max = {min(times):.0f}/{sorted(times)[len(times) // 2]:.0f}/{max(times):.0f}")


def cmd_roundtrip(args, op):
    at_w, at_r = access_token(op, args.writer), access_token(op, args.reader)
    st, _, b = call(op, "GET", f"{API}/changes/startPageToken", token=at_r)
    expect(st, b, (200,), "getStartPageToken")
    page = json.loads(b)["startPageToken"]
    started = time.monotonic()
    created = create_small(op, at_w, f"{PREFIX}rt-{int(time.time())}", os.urandom(1024), args.space)
    say(f"writer created {created['name']} in {args.space} after {(time.monotonic() - started) * 1000:.0f} ms")
    seen, polls = None, 0
    fields = "newStartPageToken,nextPageToken,changes(fileId,removed)"
    while seen is None and time.monotonic() - started < args.timeout:
        polls += 1
        query = urllib.parse.urlencode({"pageToken": page, "spaces": args.space, "fields": fields, "pageSize": 100})
        st, _, b = call(op, "GET", f"{API}/changes?{query}", token=at_r)
        expect(st, b, (200,), "changes.list")
        reply = json.loads(b)
        if any(c.get("fileId") == created["id"] for c in reply.get("changes", [])):
            seen = time.monotonic() - started
            break
        page = reply.get("nextPageToken") or reply.get("newStartPageToken") or page
        time.sleep(args.poll)
    st, _, _ = call(op, "GET", f"{API}/files/{created['id']}?fields=id", token=at_r)
    same = os.path.realpath(args.writer) == os.path.realpath(args.reader)
    say(f"reader {'(same token)' if same else '(other client)'}: "
        f"{'saw it in changes after %.1f s' % seen if seen is not None else 'never saw it in changes'} "
        f"({polls} polls every {args.poll} s); files.get by id -> HTTP {st}")
    delete(op, at_w, created["id"])
    say("writer deleted the file")


def cmd_throughput(args, op):
    if not args.approved_upload:
        raise SystemExit("throughput uploads data; rerun with --approved-upload once the owner has agreed (Q2)")
    if args.chunk % QUANTUM:
        raise SystemExit(f"--chunk must be a multiple of {QUANTUM}")
    at = access_token(op, args.token)
    total, meta = args.bytes, {"name": f"{PREFIX}tp-{int(time.time())}"}
    if args.space == "appDataFolder":
        meta["parents"] = ["appDataFolder"]
    st, h, b = call(op, "POST", f"{UPLOAD}?uploadType=resumable", token=at, data=json.dumps(meta).encode(),
                    headers={"Content-Type": "application/json; charset=UTF-8",
                             "X-Upload-Content-Type": "application/octet-stream",
                             "X-Upload-Content-Length": str(total)})
    expect(st, b, (200,), "start resumable session")
    session, sent, digest, busy, paused = h["Location"], 0, hashlib.sha256(), 0.0, False
    pending = b""
    while sent < total:
        if not paused and sent >= total // 2:
            paused = True  # behave as if the connection broke: ask the server what it has, resume from there
            st, h, b = call(op, "PUT", session, token=at, data=b"", headers={"Content-Range": f"bytes */{total}"})
            expect(st, b, (308,), "upload status query")
            have = int(h["Range"].rsplit("-", 1)[1]) + 1 if h.get("Range") else 0
            say(f"paused at {sent} bytes; server reports {have} bytes received; resuming")
            if have != sent:
                raise SystemExit("server and client disagree on the resume offset")
        size = min(args.chunk, total - sent)
        if len(pending) < size:
            pending = os.urandom(size)
        data = pending[:size]
        started = time.monotonic()
        st, h, b = call(op, "PUT", session, token=at, data=data,
                        headers={"Content-Range": f"bytes {sent}-{sent + size - 1}/{total}"})
        busy += time.monotonic() - started
        expect(st, b, (308,) if sent + size < total else (200, 201), f"chunk at {sent}")
        digest.update(data)
        sent += size
    file_id = json.loads(b)["id"]
    say(f"upload {total} bytes in {busy:.1f} s = {total * 8 / busy / 1e6:.1f} Mbit/s (chunks of {args.chunk})")
    started, got, down = time.monotonic(), 0, hashlib.sha256()
    st, _, resp = call(op, "GET", f"{API}/files/{file_id}?alt=media", token=at, stream=True)
    if st != 200:
        raise SystemExit(f"download failed: HTTP {st}")
    with resp:
        while block := resp.read(1 << 20):
            got += len(block)
            down.update(block)
    secs = time.monotonic() - started
    say(f"download {got} bytes in {secs:.1f} s = {got * 8 / secs / 1e6:.1f} Mbit/s; "
        f"sha256 {'MATCH' if down.digest() == digest.digest() else 'MISMATCH'}")
    delete(op, at, file_id)
    say("deleted the test file")


def cmd_cleanup(args, op):
    at = access_token(op, args.token)
    granted = json.load(open(args.token)).get("scope") or ""
    # A drive.file token gets 403 insufficientScope when it lists spaces=appDataFolder.
    spaces = ["drive"] + (["appDataFolder"] if "drive.appdata" in granted else [])
    deleted = 0
    for space in spaces:
        for f in list_spike_files(op, at, space):
            delete(op, at, f["id"])
            deleted += 1
            say(f"deleted {f['name']} ({space})")
    say(f"cleanup checked {', '.join(spaces)}: {deleted} spike file(s) deleted")


def main():
    ap = argparse.ArgumentParser(description="Throwaway Google Drive channel spike (D13)")
    route = ap.add_mutually_exclusive_group()
    route.add_argument("--proxy", help="explicit proxy, e.g. http://proxy.hcm.fpt.vn:80")
    route.add_argument("--direct", action="store_true", help="never use a proxy")
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("auth"); p.add_argument("--client", required=True); p.add_argument("--token", required=True)
    p.add_argument("--scope", default="file", choices=sorted(SCOPES))
    p = sub.add_parser("ping"); p.add_argument("--token", required=True)
    p.add_argument("--space", default="drive", choices=["appDataFolder", "drive"])
    p.add_argument("--count", type=int, default=5)
    p = sub.add_parser("roundtrip"); p.add_argument("--writer", required=True); p.add_argument("--reader", required=True)
    p.add_argument("--space", default="drive", choices=["appDataFolder", "drive"])
    p.add_argument("--poll", type=float, default=2); p.add_argument("--timeout", type=float, default=90)
    p = sub.add_parser("throughput"); p.add_argument("--token", required=True)
    p.add_argument("--bytes", type=int, default=50 * 1024 * 1024)
    p.add_argument("--chunk", type=int, default=8 * 1024 * 1024)
    p.add_argument("--approved-upload", action="store_true")
    p.add_argument("--space", default="drive", choices=["appDataFolder", "drive"])
    p = sub.add_parser("cleanup"); p.add_argument("--token", required=True)
    args = ap.parse_args()
    op = make_opener(args)
    say(f"proxy: {'none (direct)' if args.direct else args.proxy or 'from environment'}")
    {"auth": cmd_auth, "ping": cmd_ping, "roundtrip": cmd_roundtrip,
     "throughput": cmd_throughput, "cleanup": cmd_cleanup}[args.cmd](args, op)


if __name__ == "__main__":
    sys.exit(main())
