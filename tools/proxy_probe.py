#!/usr/bin/env python3
"""Egress probe for a machine behind a corporate HTTP proxy.

Collects the evidence a sync design depends on:
  - which destinations/ports the proxy lets through via CONNECT
  - whether the proxy intercepts TLS (issuer, verification) or strips ALPN h2 (breaks gRPC)
  - whether WebSockets pass, the idle cut-off, and whether heartbeats keep them alive (--long)
  - whether direct TCP/UDP egress exists, and how UDP gets NAT-mapped

Stdlib only (Python 3.8+): runs on Linux, Windows and Android/Termux.
Read-only by default: outbound connections to public endpoints plus a ~10 MB
download. Nothing is uploaded unless --upload-test is passed.

  python3 proxy_probe.py [--proxy URL] [--direct-only] [--long] [--upload-test] [--json FILE]
"""
import argparse
import base64
import concurrent.futures as cf
import json
import os
import platform
import secrets
import socket
import ssl
import struct
import sys
import tempfile
import time
import urllib.parse

TIMEOUT = 8
UA = "proxy-probe/1.0"

# (group, host, path) - any HTTP status proves reachability; 4xx is normal for API roots.
HTTPS_TARGETS = [
    ("baseline", "github.com", "/"),
    ("baseline", "objects.githubusercontent.com", "/"),
    ("egress-ip", "api.ipify.org", "/"),
    ("syncthing", "discovery.syncthing.net", "/v2/"),
    ("syncthing", "relays.syncthing.net", "/endpoint"),
    ("syncthing", "upgrades.syncthing.net", "/meta.json"),
    ("tailscale", "controlplane.tailscale.com", "/key?v=71"),
    ("tailscale", "login.tailscale.com", "/derpmap/default"),
    ("cloud-storage", "www.googleapis.com", "/drive/v3/about"),
    ("cloud-storage", "graph.microsoft.com", "/v1.0/me"),
    ("cloud-storage", "api.dropboxapi.com", "/2/check/user"),
    ("cloudflare", "api.cloudflare.com", "/client/v4/"),
    ("dev-tooling", "pypi.org", "/simple/"),
    ("dev-tooling", "registry.npmjs.org", "/"),
    ("dev-tooling", "proxy.golang.org", "/"),
    ("dev-tooling", "index.crates.io", "/config.json"),
    ("ip-literal", "1.1.1.1", "/"),
]
# Responses we need the body of, for follow-up tests.
BODY_HOSTS = {"api.ipify.org", "relays.syncthing.net", "login.tailscale.com"}
# Ports a sync stack might need besides 443 (portquiz.net answers HTTP on every TCP port).
PORTQUIZ = "portquiz.net"
EXTRA_TCP_PORTS = [
    (80, "http"), (8080, "alt-http"), (8443, "alt-https"), (22, "ssh/sftp"),
    (22000, "syncthing sync"), (22067, "syncthing relay"), (7844, "cloudflared"),
]
DIRECT_TCP_PORTS = [(80, "http"), (443, "https"), (22, "ssh/sftp"), (22000, "syncthing sync")]
STUN_SERVERS = [("stun.l.google.com", 19302), ("stun.cloudflare.com", 3478)]
WS_ECHO = [("ws.postman-echo.com", "/raw"), ("echo.websocket.org", "/")]
ALPN_HOSTS = ["github.com", "www.googleapis.com", "controlplane.tailscale.com"]
IDLE_STEPS = [10, 20, 30, 60, 120]
KEEPALIVE = (15, 300)  # (heartbeat interval s, total s)
PROXY_HEADERS = {"proxy-agent": "proxy_agent", "server": "server", "via": "proxy_via",
                 "x-squid-error": "squid_error", "x-cache": "x_cache"}
# Self-signed by design (Syncthing clients pin the discovery server by device ID).
EXPECTED_SELF_SIGNED = {"discovery.syncthing.net"}


class Proxy:
    def __init__(self, url):
        if "://" not in url:
            url = "http://" + url
        u = urllib.parse.urlparse(url)
        self.host, self.port = u.hostname, u.port or 80
        self.auth = None
        if u.username:
            cred = f"{urllib.parse.unquote(u.username)}:{urllib.parse.unquote(u.password or '')}"
            self.auth = base64.b64encode(cred.encode()).decode()
        self.display = f"{u.scheme}://{'***@' if u.username else ''}{self.host}:{self.port}"
        if u.scheme != "http":
            print(f"WARNING: {u.scheme}:// proxy is probed as plain http://", file=sys.stderr)


def read_head(sock):
    """Read an HTTP response head. Returns (code, status_line, headers, leftover_bytes)."""
    data = b""
    while b"\r\n\r\n" not in data and len(data) < 65536:
        chunk = sock.recv(4096)
        if not chunk:
            break
        data += chunk
    head, _, rest = data.partition(b"\r\n\r\n")
    lines = head.decode("iso-8859-1").split("\r\n")
    headers = {}
    for line in lines[1:]:
        key, sep, value = line.partition(":")
        if sep:
            headers[key.strip().lower()] = value.strip()
    parts = lines[0].split(" ", 2)
    code = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 0
    return code, lines[0], headers, rest


def dechunk(data):
    out, pos = b"", 0
    while True:
        nl = data.find(b"\r\n", pos)
        if nl < 0:
            return out
        size = int(data[pos:nl].split(b";")[0].strip() or b"0", 16)
        if size == 0:
            return out
        out += data[nl + 2:nl + 2 + size]
        pos = nl + 2 + size + 2


def connect(proxy, host, port):
    """TCP stream to host:port, through a CONNECT tunnel when proxy is set.
    Returns (sock or None, info)."""
    if proxy is None:
        return socket.create_connection((host, port), timeout=TIMEOUT), {}
    sock = socket.create_connection((proxy.host, proxy.port), timeout=TIMEOUT)
    req = f"CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\nUser-Agent: {UA}\r\n"
    if proxy.auth:
        req += f"Proxy-Authorization: Basic {proxy.auth}\r\n"
    sock.sendall((req + "\r\n").encode())
    code, status, headers, _ = read_head(sock)
    info = {"connect": status}
    info.update({name: headers[h] for h, name in PROXY_HEADERS.items() if h in headers})
    if code != 200:
        sock.close()
        return None, info
    return sock, info


def _name(rdns):
    keep = {"organizationName": "O", "commonName": "CN"}
    return ", ".join(f"{keep[k]}={v}" for rdn in rdns for k, v in rdn if k in keep)


def issuer_of(ssock):
    cert = ssock.getpeercert()
    if cert:
        return _name(cert.get("issuer", ()))
    der = ssock.getpeercert(binary_form=True)  # unverified handshake: decode the raw cert
    if not der:
        return None
    fd, path = tempfile.mkstemp(suffix=".pem")
    try:
        with os.fdopen(fd, "w") as f:
            f.write(ssl.DER_cert_to_PEM_cert(der))
        return _name(ssl._ssl._test_decode_cert(path).get("issuer", ()))
    except Exception:
        return "undecodable"
    finally:
        os.unlink(path)


def tls_open(proxy, host, port=443, alpn=None):
    """TLS to host:port. If verification fails, retries unverified so a MITM
    certificate can still be identified. Returns (ssl_sock or None, info)."""
    sock, info = connect(proxy, host, port)
    if sock is None:
        return None, info
    for verify in (True, False):
        ctx = ssl.create_default_context()
        if not verify:
            ctx.check_hostname = False
            ctx.verify_mode = ssl.CERT_NONE
        if alpn:
            ctx.set_alpn_protocols(alpn)
        try:
            ssock = ctx.wrap_socket(sock, server_hostname=host)
            break
        except ssl.SSLCertVerificationError as e:
            info["tls"] = f"VERIFY FAILED: {e.verify_message}"
            sock.close()
            sock, _ = connect(proxy, host, port)
            if sock is None:
                return None, info
    info.setdefault("tls", "verified")
    info["issuer"] = issuer_of(ssock)
    if alpn:
        info["alpn"] = ssock.selected_alpn_protocol()
    return ssock, info


def http_get(sock, host, path, body_limit=0):
    sock.sendall((f"GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {UA}\r\nAccept: */*\r\n"
                  "Accept-Encoding: identity\r\nConnection: close\r\n\r\n").encode())
    code, status, headers, body = read_head(sock)
    while body_limit and len(body) < body_limit:
        try:
            chunk = sock.recv(65536)
        except OSError:
            break
        if not chunk:
            break
        body += chunk
    if headers.get("transfer-encoding", "").lower() == "chunked":
        body = dechunk(body)
    sock.close()
    return code, status, headers, body


def route(proxy):
    return "proxy" if proxy else "direct"


def timed(fn):
    def wrapper(*args, **kwargs):
        t0 = time.monotonic()
        result = fn(*args, **kwargs)
        result["ms"] = round((time.monotonic() - t0) * 1000)
        return result
    return wrapper


@timed
def probe_https(proxy, group, host, path, body_limit=0):
    r = {"group": group, "test": f"https://{host}{path}", "route": route(proxy)}
    try:
        ssock, info = tls_open(proxy, host)
        r.update(info)
        if ssock is None:
            r["verdict"] = "BLOCKED"
            return r
        code, status, _, body = http_get(ssock, host, path, body_limit)
        r["http"] = status
        r["verdict"] = "OK" if code else "NO HTTP RESPONSE"
        if body_limit:
            r["_body"] = body.decode("utf-8", "replace")
    except Exception as e:
        r["verdict"] = f"FAIL: {type(e).__name__}: {e}"
    return r


@timed
def probe_tcp(proxy, host, port, note, http_check=True):
    r = {"group": "tcp-ports", "test": f"tcp {host}:{port} ({note})", "route": route(proxy)}
    try:
        sock, info = connect(proxy, host, port)
        r.update(info)
        if sock is None:
            r["verdict"] = "BLOCKED"
        elif http_check:
            code, status, _, _ = http_get(sock, host, "/")
            r["http"] = status
            r["verdict"] = "OK" if code else "TUNNEL UP, NO HTTP ANSWER"
        else:
            sock.close()
            r["verdict"] = "OK (tunnel up)"
    except Exception as e:
        r["verdict"] = f"FAIL: {type(e).__name__}: {e}"
    return r


@timed
def probe_plain_http(proxy, url):
    host = urllib.parse.urlparse(url).hostname
    r = {"group": "proxy", "test": f"plain GET {url}", "route": "proxy"}
    try:
        sock = socket.create_connection((proxy.host, proxy.port), timeout=TIMEOUT)
        req = f"GET {url} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {UA}\r\nConnection: close\r\n"
        if proxy.auth:
            req += f"Proxy-Authorization: Basic {proxy.auth}\r\n"
        sock.sendall((req + "\r\n").encode())
        code, status, headers, _ = read_head(sock)
        sock.close()
        r["http"] = status
        r.update({name: headers[h] for h, name in PROXY_HEADERS.items() if h in headers})
        r["verdict"] = "PROXY AUTH REQUIRED" if code == 407 else ("OK" if code else "NO RESPONSE")
    except Exception as e:
        r["verdict"] = f"FAIL: {type(e).__name__}: {e}"
    return r


@timed
def probe_alpn(proxy, host):
    r = {"group": "tls", "test": f"ALPN h2 offer to {host}", "route": route(proxy)}
    try:
        ssock, info = tls_open(proxy, host, alpn=["h2", "http/1.1"])
        r.update(info)
        if ssock is None:
            r["verdict"] = "BLOCKED"
            return r
        ssock.close()
        r["verdict"] = ("OK: h2 negotiated" if info["alpn"] == "h2"
                        else f"NO h2 (alpn={info['alpn']}): HTTP/2 + gRPC unlikely to pass")
    except Exception as e:
        r["verdict"] = f"FAIL: {type(e).__name__}: {e}"
    return r


def stun_query(sock, host, port):
    """One STUN Binding request on an existing UDP socket. Returns 'ip:port' as seen by server."""
    tid = secrets.token_bytes(12)
    sock.sendto(struct.pack("!HHI", 1, 0, 0x2112A442) + tid, (socket.gethostbyname(host), port))
    while True:
        data, _ = sock.recvfrom(2048)
        if data[8:20] == tid:
            break
    end = 20 + struct.unpack("!H", data[2:4])[0]
    pos = 20
    while pos + 4 <= end:
        atype, alen = struct.unpack("!HH", data[pos:pos + 4])
        val = data[pos + 4:pos + 4 + alen]
        if atype in (0x0020, 0x0001) and val[1] == 1:  # (XOR-)MAPPED-ADDRESS, IPv4
            mport, mip = struct.unpack("!HI", val[2:8])
            if atype == 0x0020:
                mport, mip = mport ^ 0x2112, mip ^ 0x2112A442
            return f"{socket.inet_ntoa(struct.pack('!I', mip))}:{mport}"
        pos += 4 + alen + (-alen % 4)
    return None


@timed
def probe_udp(servers=STUN_SERVERS, label="udp STUN"):
    r = {"group": "udp", "test": f"{label} " + ", ".join(f"{h}:{p}" for h, p in servers), "route": "direct"}
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.settimeout(3)
    mapped = {}
    for host, port in servers:
        try:
            mapped[f"{host}:{port}"] = stun_query(sock, host, port)
        except Exception as e:
            mapped[f"{host}:{port}"] = f"FAIL: {type(e).__name__}"
    sock.close()
    r["mapped"] = mapped
    ok = [m for m in mapped.values() if m and not m.startswith("FAIL")]
    if not ok:
        r["verdict"] = "BLOCKED (no STUN reply)"
    elif len(ok) < len(mapped):
        r["verdict"] = "PARTIAL"
    elif len(servers) == 1 or len(set(ok)) == 1:
        r["verdict"] = "OK" + (": same mapping for every server (hole punching feasible)"
                               if len(servers) > 1 else "")
    else:
        r["verdict"] = "OK, but mapping differs per server (symmetric NAT: expect relay)"
    return r


def ws_frame(payload, opcode=0x1):
    mask = secrets.token_bytes(4)
    n = len(payload)
    length = bytes([0x80 | n]) if n < 126 else bytes([0x80 | 126]) + struct.pack("!H", n)
    return bytes([0x80 | opcode]) + length + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload))


class WsStream:
    def __init__(self, sock, buf):
        self.sock, self.buf = sock, buf

    def _read(self, n):
        while len(self.buf) < n:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("closed by peer")
            self.buf += chunk
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def echo(self, text, timeout):
        self.sock.settimeout(timeout)
        self.sock.sendall(ws_frame(text.encode()))
        for _ in range(5):  # skip greetings, answer pings
            b1, b2 = self._read(2)
            n = b2 & 0x7F
            if n == 126:
                n = struct.unpack("!H", self._read(2))[0]
            elif n == 127:
                n = struct.unpack("!Q", self._read(8))[0]
            if b2 & 0x80:
                self._read(4)
            opcode, payload = b1 & 0x0F, self._read(n)
            if opcode == 0x8:
                raise ConnectionError("server sent close")
            if opcode == 0x9:
                self.sock.sendall(ws_frame(payload, 0xA))
            elif payload == text.encode():
                return True
        return False


def _alive(ws, text):
    try:
        return ws.echo(text, 15)
    except Exception:
        return False


@timed
def probe_ws(proxy, host, path, idle_steps=(), keepalive=None):
    """WebSocket echo. idle_steps: silent gaps (s) before successive echoes, to find the idle
    cut-off. keepalive=(interval, duration): echo every interval s until duration s."""
    mode = (" idle-gaps" if idle_steps else "") + (f" heartbeat-{keepalive[0]}s" if keepalive else "")
    r = {"group": "websocket", "test": f"wss://{host}{path}{mode}", "route": route(proxy)}
    try:
        ssock, info = tls_open(proxy, host)
        r.update(info)
        if ssock is None:
            r["verdict"] = "BLOCKED"
            return r
        key = base64.b64encode(secrets.token_bytes(16)).decode()
        ssock.sendall((f"GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {UA}\r\n"
                       "Upgrade: websocket\r\nConnection: Upgrade\r\n"
                       f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").encode())
        code, status, _, rest = read_head(ssock)
        r["http"] = status
        if code != 101:
            r["verdict"] = "UPGRADE REFUSED"
            return r
        ws = WsStream(ssock, rest)
        if not ws.echo("probe-0", TIMEOUT):
            r["verdict"] = "NO ECHO"
            return r
        r["verdict"] = "OK"
        opened = time.monotonic()
        survived = 0
        for step in idle_steps:
            time.sleep(step)
            if not _alive(ws, f"probe-after-{step}s"):
                r["idle"] = f"dropped after {step}s idle (last good gap {survived}s)"
                break
            survived = step
        else:
            if idle_steps:
                r["idle"] = f"survived every idle gap up to {survived}s"
        if keepalive:
            interval, duration = keepalive
            beat = 0
            while time.monotonic() - opened < duration:
                time.sleep(interval)
                beat += 1
                if not _alive(ws, f"hb-{beat}"):
                    r["heartbeat"] = (f"dropped after {round(time.monotonic() - opened)}s "
                                      f"despite {interval}s heartbeats")
                    break
            else:
                r["heartbeat"] = f"alive for {duration}s with {interval}s heartbeats"
        ssock.close()
    except Exception as e:
        r["verdict"] = f"FAIL: {type(e).__name__}: {e}"
    return r


@timed
def probe_download(proxy, nbytes=10_000_000):
    host = "speed.cloudflare.com"
    r = {"group": "throughput", "test": f"download {nbytes // 1_000_000} MB from {host}", "route": route(proxy)}
    try:
        ssock, info = tls_open(proxy, host)
        r.update(info)
        if ssock is None:
            r["verdict"] = "BLOCKED"
            return r
        t0 = time.monotonic()
        _, status, _, body = http_get(ssock, host, f"/__down?bytes={nbytes}", body_limit=nbytes)
        dt = time.monotonic() - t0
        r["http"] = status
        r["verdict"] = f"{len(body) * 8 / dt / 1e6:.1f} Mbit/s ({len(body)} bytes in {dt:.1f}s)"
    except Exception as e:
        r["verdict"] = f"FAIL: {type(e).__name__}: {e}"
    return r


@timed
def probe_upload(proxy, nbytes):
    host = "speed.cloudflare.com"
    r = {"group": "throughput", "test": f"upload {nbytes // 1_000_000} MB random bytes to {host}",
         "route": route(proxy)}
    try:
        ssock, info = tls_open(proxy, host)
        r.update(info)
        if ssock is None:
            r["verdict"] = "BLOCKED"
            return r
        payload = os.urandom(nbytes)
        t0 = time.monotonic()
        ssock.sendall((f"POST /__up HTTP/1.1\r\nHost: {host}\r\nUser-Agent: {UA}\r\n"
                       "Content-Type: application/octet-stream\r\n"
                       f"Content-Length: {nbytes}\r\nConnection: close\r\n\r\n").encode())
        for i in range(0, nbytes, 65536):
            ssock.sendall(payload[i:i + 65536])
        code, status, _, _ = read_head(ssock)
        dt = time.monotonic() - t0
        ssock.close()
        r["http"] = status
        r["verdict"] = (f"{nbytes * 8 / dt / 1e6:.1f} Mbit/s" if 200 <= code < 300
                        else f"REJECTED ({status})")
    except Exception as e:
        r["verdict"] = f"FAIL: {type(e).__name__}: {e}"
    return r


def derp_nodes(derpmap_json, regions=("sin", "hkg", "tok")):
    try:
        all_regions = json.loads(derpmap_json)["Regions"].values()
    except Exception:
        return []
    nodes = []
    for region in all_regions:
        if region.get("RegionCode") in regions and region.get("Nodes"):
            node = region["Nodes"][0]
            stun_port = node.get("STUNPort") or 3478
            nodes.append((region["RegionCode"], node["HostName"], node.get("IPv4"), stun_port))
    return nodes


def syncthing_relays(endpoint_json, n=2):
    try:
        relays = json.loads(endpoint_json)["relays"]
    except Exception:
        return []
    asia = [r for r in relays if r.get("location", {}).get("continent") == "AS"]
    picked = (asia or relays)[:n]
    out = []
    for relay in picked:
        u = urllib.parse.urlparse(relay["url"])
        out.append((u.hostname, u.port or 22067))
    return out


def run_all(tasks, workers=12):
    with cf.ThreadPoolExecutor(workers) as pool:
        futures = [pool.submit(fn, *args) for fn, *args in tasks]
        return [f.result() for f in futures]


def _host(test):
    return urllib.parse.urlparse(test).hostname if "://" in test else None


def summarize(results, proxy):
    """Derive the design-relevant conclusions from raw results."""
    lines = []
    main_route = route(proxy)
    label = "through proxy" if proxy else "direct"
    mr = [r for r in results if r.get("route") == main_route]
    if proxy:
        chain = sorted({r["proxy_via"] for r in mr if r["group"] == "proxy" and "proxy_via" in r})
        if chain:
            lines.append("Proxy chain (Via header): " + " | ".join(chain))
        if any(r["verdict"] == "PROXY AUTH REQUIRED" for r in mr):
            lines.append("Proxy requires authentication (407).")
    https_ok = [r for r in mr if r["group"] not in ("tcp-ports", "proxy") and r.get("issuer")
                and _host(r["test"]) not in EXPECTED_SELF_SIGNED]
    issuers = {r["issuer"] for r in https_ok}
    failed_verify = [r["test"] for r in https_ok if r.get("tls", "").startswith("VERIFY FAILED")]
    if failed_verify:
        lines.append(f"TLS verification FAILED {label} for: {', '.join(failed_verify)} "
                     "-> TLS interception with a CA not in this trust store.")
    if len(https_ok) >= 4 and len(issuers) == 1:
        lines.append(f"TLS interception LIKELY: one issuer for every site ({issuers.pop()}).")
    elif https_ok and not failed_verify:
        lines.append(f"No TLS interception detected: {len(issuers)} distinct issuers across {len(https_ok)} sites.")
    pinned = [r["test"] for r in mr if _host(r["test"]) in EXPECTED_SELF_SIGNED and r.get("issuer")]
    if pinned:
        lines.append(f"Self-signed by design (not interception): {', '.join(pinned)}.")
    bad = ("BLOCKED", "FAIL", "NO HTTP", "UPGRADE REFUSED", "NO ECHO")
    blocked = [r["test"] for r in mr if r["group"] not in ("tcp-ports", "proxy", "udp")
               and r["verdict"].startswith(bad)]
    if blocked:
        lines.append(f"Unreachable {label}: " + ", ".join(blocked))
    ports = [r for r in mr if r["group"] == "tcp-ports"]
    port_of = lambda r: r["test"].split(":")[1].split()[0]
    allowed = list(dict.fromkeys(port_of(r) for r in ports if r["verdict"].startswith("OK")))
    denied = list(dict.fromkeys(port_of(r) for r in ports if not r["verdict"].startswith("OK")))
    lines.append(f"TCP ports {label} (besides the HTTPS suite): allowed {allowed or 'none'}; "
                 f"denied {denied or 'none'}.")
    alpn = [r for r in mr if r["group"] == "tls"]
    if alpn:
        lines.append(f"HTTP/2 (ALPN h2) {label}: {sum(r.get('alpn') == 'h2' for r in alpn)}/{len(alpn)} hosts.")
    ws = [r for r in mr if r["group"] == "websocket"]
    if ws:
        lines.append(f"WebSocket {label}: " + "; ".join(
            f"{r['test']} {r['verdict']}" + "".join(f" [{r[k]}]" for k in ("idle", "heartbeat") if k in r)
            for r in ws))
    if proxy:
        tcp_ok = [r["test"] for r in results if r.get("route") == "direct" and r["group"] != "udp"
                  and r["verdict"].startswith("OK")]
        lines.append("Direct TCP egress (bypassing proxy): "
                     + (", ".join(tcp_ok) if tcp_ok else "NONE - all traffic must use the proxy") + ".")
    for r in results:
        if r["group"] == "udp":
            lines.append(f"UDP (direct): {r['test']} -> {r['verdict']}")
    return lines


def main():
    ap = argparse.ArgumentParser(description="Egress probe for machines behind a corporate proxy.")
    ap.add_argument("--proxy", help="http://[user:pass@]host:port (default: https_proxy/http_proxy env)")
    ap.add_argument("--direct-only", action="store_true", help="ignore proxy env (home/mobile networks)")
    ap.add_argument("--long", action="store_true",
                    help="also find the WebSocket idle cut-off and test heartbeat survival (~5 min)")
    ap.add_argument("--upload-test", action="store_true",
                    help="POST 1 MB and 20 MB of random bytes to speed.cloudflare.com")
    ap.add_argument("--json", help="write raw results to this file")
    args = ap.parse_args()

    proxy_url = args.proxy or next((os.environ[k] for k in ("https_proxy", "HTTPS_PROXY", "http_proxy",
                                                            "HTTP_PROXY") if os.environ.get(k)), None)
    proxy = None if args.direct_only or not proxy_url else Proxy(proxy_url)
    env = {k: ("***" if "@" in v else v) for k, v in os.environ.items()
           if k.lower() in ("http_proxy", "https_proxy", "all_proxy", "no_proxy")}
    meta = {"host": socket.gethostname(), "os": platform.platform(), "python": platform.python_version(),
            "proxy": proxy.display if proxy else None, "env": env,
            "started": time.strftime("%Y-%m-%d %H:%M:%S %z")}
    print(json.dumps(meta, indent=2))

    # Main suite runs over the route this machine really uses: the proxy if one is set, else direct.
    tasks = []
    if proxy:
        tasks += [(probe_plain_http, proxy, u) for u in ("http://example.com/", "http://neverssl.com/")]
    tasks += [(probe_https, proxy, g, h, p, 300_000 if h in BODY_HOSTS else 0) for g, h, p in HTTPS_TARGETS]
    tasks += [(probe_tcp, proxy, PORTQUIZ, port, note) for port, note in EXTRA_TCP_PORTS]
    tasks += [(probe_alpn, proxy, h) for h in ALPN_HOSTS]
    tasks += [(probe_ws, proxy, h, p) for h, p in WS_ECHO]
    tasks += [(probe_download, proxy)]
    if proxy:  # is there any egress that bypasses the proxy?
        tasks += [(probe_https, None, "direct", "github.com", "/"),
                  (probe_https, None, "direct", "api.ipify.org", "/", 1000)]
        tasks += [(probe_tcp, None, PORTQUIZ, port, note) for port, note in DIRECT_TCP_PORTS]
    tasks += [(probe_udp,)]
    results = run_all(tasks)

    # Follow-ups that depend on fetched bodies (DERP map, Syncthing relay pool).
    main_route = route(proxy)
    bodies = {_host(r["test"]): r.pop("_body") for r in results if "_body" in r and r["route"] == main_route}
    follow = []
    for code, hostname, ipv4, stun_port in derp_nodes(bodies.get("login.tailscale.com", "")):
        follow.append((probe_https, proxy, f"tailscale-derp-{code}", hostname, "/derp/probe"))
        if ipv4 and stun_port > 0:
            follow.append((probe_udp, [(ipv4, stun_port)], f"udp STUN DERP-{code}"))
    for ip, port in syncthing_relays(bodies.get("relays.syncthing.net", "")):
        follow.append((probe_tcp, proxy, ip, port, "syncthing relay", False))
        if proxy:
            follow.append((probe_tcp, None, ip, port, "syncthing relay", False))
    results += run_all(follow)
    for r in results:
        if _host(r["test"]) == "api.ipify.org":
            r["egress_ip"] = bodies.get("api.ipify.org") if r["route"] == main_route else r.pop("_body", None)
        r.pop("_body", None)

    if args.long:
        print(f"\n--long: idle gaps {IDLE_STEPS}s and {KEEPALIVE[0]}s heartbeats for {KEEPALIVE[1]}s "
              f"on each echo server (~{max(sum(IDLE_STEPS), KEEPALIVE[1]) // 60 + 1} min)...", flush=True)
        results += run_all([(probe_ws, proxy, h, p, IDLE_STEPS) for h, p in WS_ECHO]
                           + [(probe_ws, proxy, h, p, (), KEEPALIVE) for h, p in WS_ECHO])
    if args.upload_test:
        results += [probe_upload(proxy, n) for n in (1_000_000, 20_000_000)]

    print()
    for r in sorted(results, key=lambda r: (r.get("route", ""), r["group"], r["test"])):
        extra = {k: v for k, v in r.items() if k not in ("group", "test", "verdict", "route")}
        print(f"[{r.get('route', '?'):6}] {r['group']:18} {r['test']:58} {r['verdict']}")
        if extra:
            print(f"{'':28}{json.dumps(extra, ensure_ascii=False)}")
    findings = summarize(results, proxy)
    print("\nFINDINGS")
    for line in findings:
        print(f"  - {line}")
    if args.json:
        with open(args.json, "w", encoding="utf-8") as f:
            json.dump({"meta": meta, "results": results, "findings": findings}, f, indent=2, ensure_ascii=False)
        print(f"\nraw results -> {args.json}")


if __name__ == "__main__":
    main()
