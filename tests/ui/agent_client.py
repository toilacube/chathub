#!/usr/bin/env python3
"""A stand-in AI agent for the `agents` UI scenario: a DevTools client (standard library only, as
the harness runs with -I) on the address `chathub --cdp-url` prints.

  agent_client.py drive <url> <out-dir>   connect, drive the Messenger page, try what Chathub
                                          refuses; prints the results as JSON
  agent_client.py hold <url>              connect and wait until Chathub closes the connection;
                                          prints {"closed_after": seconds} or {"closed_after": null}
  agent_client.py refused <url>           prints {"refused": true} if nothing listens any more
"""

import base64
import json
import os
import socket
import struct
import sys
import time
from urllib.parse import urlparse


class Closed(Exception):
    pass


def upgrade(url: str, origin: str | None = None):
    """Opens the WebSocket; returns (socket, None) or (None, the HTTP status line)."""
    u = urlparse(url)
    s = socket.create_connection((u.hostname, u.port), timeout=10)
    key = base64.b64encode(os.urandom(16)).decode()
    head = (f"GET {u.path} HTTP/1.1\r\nHost: {u.hostname}:{u.port}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n")
    if origin:
        head += f"Origin: {origin}\r\n"
    s.sendall((head + "\r\n").encode())
    buf = b""
    while b"\r\n\r\n" not in buf:
        chunk = s.recv(1)
        if not chunk:
            break
        buf += chunk
    status = buf.split(b"\r\n", 1)[0].decode(errors="replace")
    if " 101 " not in status:
        s.close()
        return None, status
    return s, None


def recv_exact(s, n):
    data = b""
    while len(data) < n:
        chunk = s.recv(n - len(data))
        if not chunk:
            raise Closed()
        data += chunk
    return data


class Cdp:
    def __init__(self, s):
        self.s, self.next, self.events = s, 0, []

    def send_frame(self, text: str):
        data = text.encode()
        mask = os.urandom(4)
        n = len(data)
        head = bytes([0x81]) + (bytes([0x80 | n]) if n < 126 else
                                bytes([0x80 | 126]) + struct.pack(">H", n) if n < 65536 else
                                bytes([0x80 | 127]) + struct.pack(">Q", n))
        self.s.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def recv_frame(self):
        h = recv_exact(self.s, 2)
        n = h[1] & 0x7F
        if n == 126:
            n = struct.unpack(">H", recv_exact(self.s, 2))[0]
        elif n == 127:
            n = struct.unpack(">Q", recv_exact(self.s, 8))[0]
        data = recv_exact(self.s, n)
        if h[0] & 0x0F == 8:
            raise Closed()
        return json.loads(data)

    def call(self, method, params=None, session=None, timeout=10):
        self.next += 1
        print(f"  {method}", file=sys.stderr, flush=True)  # where an agent stuck stopped
        msg = {"id": self.next, "method": method, "params": params or {}}
        if session:
            msg["sessionId"] = session
        self.send_frame(json.dumps(msg))
        self.s.settimeout(timeout)
        while True:
            m = self.recv_frame()
            if m.get("id") == self.next:
                return m
            self.events.append(m)


def drive(url: str, out: str) -> dict:
    r = {}
    bad = url[:-1] + ("0" if url[-1] != "0" else "1")
    r["wrong_secret"] = upgrade(bad)[1]
    r["web_page_origin"] = upgrade(url, origin="https://evil.example")[1]

    s, status = upgrade(url)
    if not s:
        r["connect"] = status
        return r
    cdp = Cdp(s)
    v = cdp.call("Browser.getVersion")
    r["browser"] = v.get("result", {}).get("product")
    targets = cdp.call("Target.getTargets")["result"]["targetInfos"]
    pages = {t["url"].rsplit("#", 1)[-1]: t["targetId"] for t in targets if t["type"] == "page"}
    r["pages"] = sorted(pages)
    msg_id = pages.get("Messenger")
    attach = cdp.call("Target.attachToTarget", {"targetId": msg_id, "flatten": True})
    sid = attach["result"]["sessionId"]

    def ev(expr):
        res = cdp.call("Runtime.evaluate", {"expression": expr, "returnByValue": True}, sid)
        return res.get("result", {}).get("result", {}).get("value")

    r["title"] = ev("document.title")
    tree = cdp.call("Accessibility.getFullAXTree", {}, sid)["result"]["nodes"]
    r["ax_buttons"] = sorted({n.get("name", {}).get("value", "") for n in tree
                              if n.get("role", {}).get("value") == "button"} - {""})

    def click(element_id):
        box = json.loads(ev(f"JSON.stringify(document.getElementById('{element_id}').getBoundingClientRect())"))
        x, y = box["x"] + box["width"] / 2, box["y"] + box["height"] / 2
        for kind in ("mouseMoved", "mousePressed", "mouseReleased"):
            cdp.call("Input.dispatchMouseEvent", {"type": kind, "x": x, "y": y, "button": "left",
                                                  "buttons": 1 if kind == "mousePressed" else 0,
                                                  "clickCount": 1}, sid)

    click("notify")
    click("badge")
    click("field")
    cdp.call("Input.insertText", {"text": "Agent gõ tiếng Việt"}, sid)
    r["field"] = ev("document.getElementById('field').value")

    shot = cdp.call("Page.captureScreenshot", {"format": "png"}, sid, timeout=10)
    if "result" in shot:
        with open(os.path.join(out, "agent-messenger.png"), "wb") as f:
            f.write(base64.b64decode(shot["result"]["data"]))
        r["screenshot"] = "agent-messenger.png"
    else:
        r["screenshot"] = shot.get("error")

    # A service out of sight: Chathub gives it no frames. Does a screenshot still come?
    wa = cdp.call("Target.attachToTarget", {"targetId": pages.get("WhatsApp"), "flatten": True})
    wsid = wa["result"]["sessionId"]
    try:
        t0 = time.time()
        shot = cdp.call("Page.captureScreenshot", {"format": "png"}, wsid, timeout=4)
        r["hidden_screenshot"] = "ok" if "result" in shot else shot.get("error")
        r["hidden_screenshot_s"] = round(time.time() - t0, 2)
        if "result" in shot:
            with open(os.path.join(out, "agent-whatsapp-hidden.png"), "wb") as f:
                f.write(base64.b64decode(shot["result"]["data"]))
    except socket.timeout:
        r["hidden_screenshot"] = "timeout"
        cdp.s.settimeout(10)

    refused = {}
    for method, params, session in [
        ("Browser.close", {}, None),
        ("Target.createTarget", {"url": "about:blank"}, None),
        ("Target.closeTarget", {"targetId": msg_id}, None),
        ("Emulation.setDeviceMetricsOverride", {"width": 800, "height": 600, "deviceScaleFactor": 1, "mobile": False}, sid),
        ("Network.clearBrowserCookies", {}, sid),
        ("Page.navigate", {"url": "https://example.com/"}, sid),
    ]:
        # (Page.navigate to data:/about: is refused too: unit-tested in src/agents.rs.)
        res = cdp.call(method, params, session)
        refused[method] = res.get("error", {}).get("message", "NOT REFUSED")
    r["refused"] = refused
    # Same-site navigation is allowed (the test page stands in for the service's own site). On
    # WhatsApp, so Messenger keeps what the agent typed for the scenario's screenshot.
    nav = cdp.call("Page.navigate", {"url": url_of(targets, pages.get("WhatsApp"))}, wsid)
    r["same_site_navigate"] = "ok" if "result" in nav else nav.get("error")
    r["targets_after"] = len([t for t in cdp.call("Target.getTargets")["result"]["targetInfos"]
                              if t["type"] == "page"])
    s.close()
    return r


def url_of(targets, target_id):
    return next(t["url"] for t in targets if t["targetId"] == target_id)


def hold(url: str) -> dict:
    s, status = upgrade(url)
    if not s:
        return {"connect": status}
    cdp = Cdp(s)
    cdp.call("Target.getTargets")
    print(json.dumps({"connected": True}), flush=True)
    t0 = time.time()
    s.settimeout(30)
    try:
        while True:
            cdp.recv_frame()
    except (Closed, OSError):
        return {"closed_after": round(time.time() - t0, 2)}


def refused(url: str) -> dict:
    u = urlparse(url)
    try:
        socket.create_connection((u.hostname, u.port), timeout=3).close()
        return {"refused": False}
    except OSError:
        return {"refused": True}


if __name__ == "__main__":
    mode, url = sys.argv[1], sys.argv[2]
    if mode == "drive":
        print(json.dumps(drive(url, sys.argv[3]), ensure_ascii=False))
    elif mode == "hold":
        print(json.dumps(hold(url)))
    else:
        print(json.dumps(refused(url)))
