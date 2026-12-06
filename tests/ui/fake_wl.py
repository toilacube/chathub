#!/usr/bin/env python3
"""A fake desktop clipboard for the UI tests, standing in for wl-paste and wl-copy so a test never
reads or writes the user's real clipboard. The clipboard is a directory:

  types     its MIME types, one per line (empty: nothing copied)
  serial    bumped on every change (what --watch polls)
  data/<n>  the bytes of the n-th type in `types`
  copies    one line per wl-copy: "<mime> <bytes as hex>"

  fake_wl.py <dir> paste --watch CMD...          prints CMD's output now and on each change
  fake_wl.py <dir> paste --list-types
  fake_wl.py <dir> paste [--no-newline] --type MIME
  fake_wl.py <dir> copy --type MIME              (data on stdin)
  fake_wl.py <dir> set MIME TEXT                 the test "copies on the desktop"
"""

import os
import subprocess
import sys
import time
from pathlib import Path


def types(d: Path):
    try:
        return [t for t in (d / "types").read_text().splitlines() if t]
    except OSError:
        return []


def serial(d: Path):
    try:
        return (d / "serial").read_text()
    except OSError:
        return ""


def write(d: Path, entries):
    """Replaces the clipboard with [(mime, bytes)], atomically enough for a poller."""
    (d / "data").mkdir(parents=True, exist_ok=True)
    for i, (_, data) in enumerate(entries):
        (d / "data" / str(i)).write_bytes(data)
    tmp = d / "types.tmp"
    tmp.write_text("".join(m + "\n" for m, _ in entries))
    os.replace(tmp, d / "types")
    tmp = d / "serial.tmp"
    tmp.write_text(str(time.monotonic_ns()))
    os.replace(tmp, d / "serial")


def arg(args, name):
    return args[args.index(name) + 1] if name in args else None


def main():
    d, mode, args = Path(sys.argv[1]), sys.argv[2], sys.argv[3:]
    d.mkdir(parents=True, exist_ok=True)
    if mode == "set":
        mime, text = args[0], args[1]
        write(d, [(mime, text.encode()), ("text/plain", text.encode())] if mime.startswith("text/") else [(mime, text.encode())])
    elif mode == "copy":
        mime = arg(args, "--type") or "text/plain"
        data = sys.stdin.buffer.read()
        with open(d / "copies", "a") as f:
            f.write(f"{mime} {data.hex()}\n")
        write(d, [(mime, data)])
    elif mode == "paste" and "--watch" in args:
        cmd = args[args.index("--watch") + 1:]
        last = None
        while True:
            now = serial(d)
            if now != last:
                last = now
                out = subprocess.run(cmd, capture_output=True).stdout
                sys.stdout.buffer.write(out)
                sys.stdout.flush()
            time.sleep(0.1)
    elif mode == "paste" and "--list-types" in args:
        for t in types(d):
            print(t)
    elif mode == "paste":
        ts = types(d)
        want = arg(args, "--type") or (ts[0] if ts else None)
        if want not in ts:
            sys.exit(1)
        data = (d / "data" / str(ts.index(want))).read_bytes()
        try:
            sys.stdout.buffer.write(data)
            sys.stdout.flush()
        except BrokenPipeError:
            pass
    else:
        sys.exit(f"fake_wl: unknown {mode} {args}")


if __name__ == "__main__":
    main()
