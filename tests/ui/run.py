#!/usr/bin/env python3
"""End-to-end UI test of Chathub (Rune) without touching the desktop.

Runs the release binary headless (Rune's `--realtime --script`) with:
  - stand-in native apps: private copies of foot (Zalo, Telegram) and bash (a Slack that keeps
    crashing), so Chathub can never mistake the user's own foot or shells for its apps;
  - the local test page (tests/ui/web/index.html) as Messenger, WhatsApp and X, in a throwaway
    Chromium profile;
  - throwaway settings, no D-Bus (no notifications, portals or tray), CHATHUB_DESKTOP=log;
  - a fake desktop clipboard (tests/ui/fake_wl.py) in place of wl-paste/wl-copy, so a test never
    reads or writes the user's real clipboard.
Then checks the log, the saved settings, the screenshots, and that no process is left behind.

  python3 -I tests/ui/run.py smoke [--lang vi] [--keep]
  python3 -I tests/ui/run.py links     Messenger's links (its link shim, a popup that leaves the
                                       site, a Facebook post) open in the system browser
  python3 -I tests/ui/run.py sleep     services fall asleep out of sight and wake when opened
  python3 -I tests/ui/run.py fit       a web page fits its pane at 1.25x (CHATHUB_TEST_SIZE=WxH)
  python3 -I tests/ui/run.py input     clipboard both ways, input method into foot and a web page
  python3 -I tests/ui/run.py drop      files dragged from the desktop into a web page and a
                                       desktop app
  python3 -I tests/ui/run.py ime-v1    input method into Electron 22 (Zalo's text-input v1)
  python3 -I tests/ui/run.py zalo      Settings' Zalo CLI card installs zalo-cli, the skills and
                                       the MCP server into a home of the test's own
  python3 -I tests/ui/run.py slack   the same for Settings' Slack CLI card and the slack-cli
                                       Chathub came with (a stand-in)
  python3 -I tests/ui/run.py appearance  System / Light / Dark: Chathub, the web pages and a
                                       desktop app on a private bus with a fake portal whose
                                       color scheme flips mid-run (needs dbus-daemon, python3-gi)
  python3 -I tests/ui/run.py inbox     the inbox: a page notification, an app's notifications on
                                       Chathub's bus and a stand-in zalo-cli (tests/ui/fake_inbox.py),
                                       the inbox panel, opening a message, chathub --inbox, the
                                       Settings switch (needs dbus-daemon, python3-gi)
  python3 -I tests/ui/run.py reply     conversations, history and replies through stand-ins of
                                       zalo-cli and slack-cli (tests/ui/fake_inbox.py)
  python3 -I tests/ui/run.py gpu       a Chromium app window as Telegram: its GPU buffers reach the
                                       screen in the right colours and place, read by Rune itself
                                       (CHATHUB_DMABUF_COPY=1: copied on the CPU instead)
  python3 -I tests/ui/run.py agents    Settings' AI agents switch: an agent (agent_client.py)
                                       drives Messenger on `chathub --cdp-url`, is refused what
                                       would break Chathub, and is cut off when it is turned off
  python3 -I tests/ui/run.py perf      CPU and memory per phase, startup times, frame times;
                                       CHATHUB_TEST_SIZE=WxH (logical), CHATHUB_TEST_SCALE,
                                       CHATHUB_PERF_FPS (2 by default; 60 for a monitor's pace).
                                       Writes shots/perf-<size>-<scale>-<fps>/report.{md,json}.
"""

import configparser
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent  # the repository
BIN = Path(os.environ.get("CHATHUB_BIN") or ROOT / "target" / "release" / "chathub")


def fail(msg):
    print(f"FAIL: {msg}")
    return False


def leftovers(tmp: Path):
    """Processes still running from this test: our app copies, or a Chromium on our profile."""
    found = []
    for d in Path("/proc").iterdir():
        if not d.name.isdigit():
            continue
        try:
            exe = os.readlink(d / "exe")
        except OSError:
            exe = ""
        try:
            cmd = (d / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")
        except OSError:
            continue
        if exe.startswith(str(tmp)) or str(tmp) in cmd:
            found.append(f"{d.name} {cmd[:120]}")
    return found


def stand_ins(tmp: Path, env: dict):
    bindir = tmp / "bin"
    bindir.mkdir()
    foot = shutil.which("foot")
    bash = shutil.which("bash")
    if not foot or not bash:
        sys.exit("needs foot and bash")
    for name, src in [("fake-zalo", foot), ("fake-telegram", foot), ("fake-slack", bash), ("fake-shell", bash)]:
        shutil.copy2(src, bindir / name)
    shell = bindir / "fake-shell"
    env["CHATHUB_APP_ZALO"] = (
        f'{bindir}/fake-zalo -T Zalo {shell} -c "echo Zalo stand-in, a foot terminal; exec {shell} --norc -i"'
    )
    env["CHATHUB_APP_TELEGRAM"] = (
        f'{bindir}/fake-telegram -T "Telegram (2)" {shell} -c "echo Telegram stand-in; exec sleep 600"'
    )
    env["CHATHUB_APP_SLACK"] = f'{bindir}/fake-slack -c "echo slack: cannot open the profile >&2; exit 3"'


ZALO_SKILLS = ["zalo", "zalo-history", "zalo-send"]

# claude for the zalo and slack scenarios: `claude mcp add --scope user NAME -- CMD [ARGS]`
# writes the server into the config file of $CLAUDE_CONFIG_DIR (else ~/.claude.json), as Claude
# Code does.
FAKE_CLAUDE = '''
import json, os, sys, time
from pathlib import Path
args = sys.argv[1:]
if args[:4] != ["mcp", "add", "--scope", "user"] or args[5:6] != ["--"] or len(args) < 7:
    sys.exit(f"unexpected arguments: {args}")
name, command = args[4], args[6:]
home = Path(os.environ["HOME"])
d = os.environ.get("CLAUDE_CONFIG_DIR")
config = Path(d) / ".claude.json" if d else home / ".claude.json"
with open(home.parent / "claude-calls", "a") as f:
    f.write(f"{config} {name} {' '.join(command)}\\n")
time.sleep(0.6)  # long enough for the button to say so
data = json.loads(config.read_text()) if config.exists() else {}
data.setdefault("mcpServers", {})[name] = {"type": "stdio", "command": command[0], "args": command[1:]}
config.write_text(json.dumps(data))
'''

# slack-cli as Chathub's packages bring it, for the slack scenario: who it is signed in as is
# made up (no real Slack is read), and each run is logged.
FAKE_SLACK_CLI = '''#!/bin/sh
echo "$*" >> "$(dirname "$(readlink -f "$0")")/../slack-cli-calls"
[ "$*" = "status --json" ] || exit 2
echo '{"problems": [], "sources": [{"dir": "/x", "name": "Slack"}], "workspaces": [
  {"domain": "acme", "id": "T0", "ok": true, "source": "Slack", "user": "an", "userId": "U0", "workspace": "Acme"}]}'
'''


SYSTEM_BIN = {"/usr/bin", "/bin", "/usr/sbin", "/sbin", "/usr/local/bin", "/usr/local/sbin"}


def zalo_home(tmp: Path, env: dict, slack: bool = False) -> str | None:
    """A home of the test's own with a Zalo for Linux install (clients and skills), or for
    `slack` a slack-cli bundle like the packages' ($CHATHUB_SLACK_CLI), and a second Claude Code
    config dir in use; a fake claude first on PATH, and the user's own zalo-cli, zalo-mcp,
    slack-cli and claude out of it. Chathub's Settings install into this home, never into yours.
    Returns why the scenario cannot run, if it cannot."""
    dirs = []
    for d in env.get("PATH", "").split(":"):
        has = [t for t in ("zalo-cli", "zalo-mcp", "slack-cli", "claude") if d and (Path(d) / t).exists()]
        if not has:
            dirs.append(d)
        elif d in SYSTEM_BIN:
            # A claude there is behind the fake one; a zalo-cli there would count as installed.
            if has != ["claude"]:
                return f"{d} has {', '.join(has)}"
            dirs.append(d)
    home = tmp / "home"
    if slack:
        bundle = tmp / "lib/chathub/slack-cli"
        (bundle / "skills/slack").mkdir(parents=True)
        (bundle / "skills/slack/SKILL.md").write_text("---\n")
        (bundle / "slack-cli").write_text(FAKE_SLACK_CLI)
        (bundle / "slack-cli").chmod(0o755)
        env["CHATHUB_SLACK_CLI"] = str(bundle)
    else:
        src = home / ".local/share/zalo-linux/current"
        (src / "clients").mkdir(parents=True)
        for tool in ("zalo-cli", "zalo-mcp"):
            (src / "clients" / f"{tool}.mjs").write_text("")
        for skill in ZALO_SKILLS:
            (src / "skills" / skill).mkdir(parents=True)
            (src / "skills" / skill / "SKILL.md").write_text("---\n")
    home.mkdir(exist_ok=True)
    (home / ".claude-work").mkdir()
    (home / ".claude-work" / ".claude.json").write_text("{}")
    claude = tmp / "bin" / "claude"
    claude.write_text(f"#!{sys.executable} -I\n{FAKE_CLAUDE}")
    claude.chmod(0o755)
    env["HOME"] = str(home)
    # Font and shader caches stay where they are.
    env["XDG_CACHE_HOME"] = os.environ.get("XDG_CACHE_HOME") or str(Path.home() / ".cache")
    for k in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "CLAUDE_CONFIG_DIR"):
        env.pop(k, None)
    env["PATH"] = ":".join([str(tmp / "bin")] + [d for d in dirs if d])
    return None


BUS_CONFIG = """<busconfig>
  <type>session</type>
  <listen>unix:path={socket}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"""


def private_desktop(tmp: Path, env: dict):
    """A session bus of the test's own (no service activation) with a fake portal on it whose
    color scheme starts dark; the Telegram stand-in reads the scheme through Chathub's proxy.
    Returns (processes, portal) or why the scenario cannot run."""
    try:
        import gi  # noqa: F401  (the fake portal and app run on PyGObject)
    except ImportError:
        return "no PyGObject (python3-gi)"
    if not shutil.which("dbus-daemon"):
        return "no dbus-daemon"
    socket = tmp / "bus"
    conf = tmp / "bus.conf"
    conf.write_text(BUS_CONFIG.format(socket=socket))
    daemon = subprocess.Popen(["dbus-daemon", f"--config-file={conf}", "--nofork", "--nopidfile",
                               "--print-address=1"],
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    # The daemon prints its address once it accepts connections. Its socket file appears earlier
    # (at bind, before listen), and the fake portal connecting then would be refused.
    printed = daemon.stdout.readline()
    daemon.stdout.close()
    if not printed:
        daemon.kill()
        return "dbus-daemon did not start"
    env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={socket}"
    ready = tmp / "portal-ready"
    portal = subprocess.Popen([sys.executable, "-I", str(HERE / "fake_portal.py"), str(ready), "1"],
                              env=env, stdout=open(tmp / "portal.log", "wb"), stderr=subprocess.STDOUT)
    for _ in range(100):
        if ready.exists():
            break
        time.sleep(0.05)
    else:
        portal.kill()
        daemon.kill()
        return "the fake portal did not start: " + (tmp / "portal.log").read_text(errors="replace")
    env["CHATHUB_APP_TELEGRAM"] = (
        f'{tmp}/bin/fake-telegram -T "Telegram (2)" {sys.executable} -I {HERE / "fake_bus_app.py"} {tmp / "telegram-bus"}'
    )
    return [portal, daemon], portal


CLK_TCK = os.sysconf("SC_CLK_TCK")


def tree(root: int):
    """`root` and its descendants: {pid: (ppid, exe, cpu ticks, start time)}."""
    procs = {}
    for d in Path("/proc").iterdir():
        if not d.name.isdigit():
            continue
        try:
            stat = (d / "stat").read_text()
            fields = stat[stat.rindex(")") + 2:].split()
            exe = os.readlink(d / "exe")
        except (OSError, ValueError):
            continue
        procs[int(d.name)] = (int(fields[1]), exe, int(fields[11]) + int(fields[12]), int(fields[19]))
    keep, todo = {}, [root]
    while todo:
        p = todo.pop()
        if p in procs and p not in keep:
            keep[p] = procs[p]
            todo.extend(c for c, v in procs.items() if v[0] == p)
    return keep


def pss_kib(pid: int) -> int:
    try:
        for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
            if line.startswith("Pss:"):
                return int(line.split()[1])
    except OSError:
        pass
    return 0


def group(pid: int, root: int, exe: str) -> str | None:
    if pid == root:
        return "chathub"
    if "chromium" in exe or "chrome" in exe:
        return "chromium"
    if "python" in Path(exe).name:
        return None  # the harness's fake wl-paste/wl-copy: not a cost of the apps
    return "apps"


class Sampler:
    """Samples Chathub's process tree while a scenario runs: CPU time per process and PSS per
    group (Chathub itself, Chromium, the stand-in apps), and when log lines first appear."""

    GROUPS = ("chathub", "chromium", "apps")

    def __init__(self, proc, log: Path, start: float, watch):
        import threading
        self.proc, self.log, self.start, self.watch = proc, log, start, watch
        # (t, {(pid, start time): (group, ticks)}, {group: PSS KiB} or None)
        self.samples = []
        self.seen = {}
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()

    def run(self):
        n = 0
        while self.proc.poll() is None:
            t = time.time() - self.start
            text = self.log.read_text(errors="replace") if self.log.exists() else ""
            for w in self.watch:
                if w not in self.seen and w in text:
                    self.seen[w] = t
            # PSS costs a walk of every mapping: once a second is enough.
            with_pss = n % 4 == 0
            ticks, pss = {}, {g: 0 for g in self.GROUPS}
            for pid, (_, exe, cpu, started) in tree(self.proc.pid).items():
                g = group(pid, self.proc.pid, exe)
                if g is None:
                    continue
                # Keyed by start time too: a pid used again is another process.
                ticks[(pid, started)] = (g, cpu)
                if with_pss:
                    pss[g] += pss_kib(pid)
            self.samples.append((t, ticks, pss if with_pss else None))
            n += 1
            time.sleep(0.25)

    def window(self, a: float, b: float):
        """CPU % of one core and mean PSS (MiB) per group between a and b seconds."""
        inside = [s for s in self.samples if a <= s[0] <= b]
        if len(inside) < 2:
            return None
        t0, t1 = inside[0][0], inside[-1][0]
        # Each process's ticks from its first to its last sample in the window; one started
        # inside it counts from zero. One that exits loses at most its last 0.25 s.
        first, last = {}, {}
        for _, ticks, _ in inside:
            for key, (g, cpu) in ticks.items():
                first.setdefault(key, (g, cpu if key in inside[0][1] else 0))
                last[key] = (g, cpu)
        used = {g: 0 for g in self.GROUPS}
        for key, (g, cpu) in last.items():
            used[g] += cpu - first[key][1]
        out = {}
        for g in self.GROUPS:
            mem = [s[2][g] for s in inside if s[2]]
            out[g] = {"cpu_pct": round(used[g] / CLK_TCK / (t1 - t0) * 100, 1),
                      "pss_mib": round(sum(mem) / len(mem) / 1024, 1) if mem else None,
                      "processes": sum(1 for gg, _ in inside[-1][1].values() if gg == g)}
        return out


# The phases of perf.json (keep the two in step): from a little after each step settles to
# just before the next one.
PERF_WINDOWS = [
    ("desktop app on screen, idle", 9.0, 16.0),
    ("desktop app printing non-stop (seq)", 19.0, 27.5),
    ("web service on screen, idle", 31.0, 40.0),
    ("split view (web + desktop app), idle", 43.0, 50.0),
    ("GPU app on screen, drawing every frame", 54.0, 62.0),
]


def gpu_app(tmp: Path, page: str) -> str | None:
    """A Telegram stand-in that draws on the GPU: a Chromium of its own showing web/<page> as an
    app window, which hands the compositor linear ARGB8888 dmabufs, as Telegram, Slack and Zalo
    do. None without Chromium."""
    browser = next(filter(None, map(shutil.which, ["chromium", "chromium-browser", "google-chrome"])), None)
    if not browser:
        return None
    return (f"{browser} --ozone-platform=wayland --user-data-dir={tmp}/gpu-app --no-first-run "
            f"--no-default-browser-check --password-store=basic --app={(HERE / 'web' / page).as_uri()}")


def perf_gpu_app(tmp: Path) -> str | None:
    """perf's Telegram stand-in: web/animate.html, which draws every frame.
    CHATHUB_PERF_GPU_APP replaces it."""
    return os.environ.get("CHATHUB_PERF_GPU_APP") or gpu_app(tmp, "animate.html")


def png_pixels(path: Path):
    """Reads an 8-bit RGB or RGBA PNG (as Rune writes them): returns (width, height, rgb(x, y))."""
    import struct
    import zlib
    data = path.read_bytes()
    pos, idat = 8, b""
    while pos < len(data):
        length, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + length]
        if kind == b"IHDR":
            w, h, depth, color = struct.unpack(">IIBB", body[:10])
            assert depth == 8 and color in (2, 6), f"{path.name}: depth {depth}, color type {color}"
        elif kind == b"IDAT":
            idat += body
        pos += 12 + length
    bpp = 3 if color == 2 else 4
    raw, stride = zlib.decompress(idat), w * bpp
    rows, prev = [], bytearray(stride)
    for y in range(h):
        f, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            if f == 1:
                line[i] = (line[i] + a) & 255
            elif f == 2:
                line[i] = (line[i] + b) & 255
            elif f == 3:
                line[i] = (line[i] + (a + b) // 2) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append(line)
        prev = line
    return w, h, lambda x, y: tuple(rows[y][x * bpp:x * bpp + 3])
# Where a service's pane starts at 1200 points wide (the sidebar's width), for the gpu scenario.
GPU_PANE_LEFT = 64
PERF_EVENTS = ["[comp] listening", "[chathub] telegram window", "[chathub] zalo window",
               "[chathub] messenger window", "[chathub] x window", "[chathub] messenger icon"]


def perf_report(sampler: Sampler, log: str, out: Path, size: str, scale: str, fps: str) -> tuple[str, list]:
    rows = []
    for name, a, b in PERF_WINDOWS:
        w = sampler.window(a, b)
        if w:
            rows.append((name, w))
    stats = list(dict.fromkeys(line for line in log.splitlines() if line.startswith("rune: ")))
    stripped = None
    with tempfile.TemporaryDirectory() as d:
        if shutil.which("strip") and subprocess.run(["strip", "-o", f"{d}/c", str(BIN)]).returncode == 0:
            stripped = os.path.getsize(f"{d}/c")
    peak = {g: max((s[2][g] for s in sampler.samples if s[2]), default=0) for g in Sampler.GROUPS}
    data = {"size": size, "scale": scale, "fps": fps, "windows": dict(rows), "events_s": sampler.seen,
            "peak_pss_mib": {g: round(v / 1024, 1) for g, v in peak.items()},
            "binary_bytes": os.path.getsize(BIN), "binary_stripped_bytes": stripped, "rune": stats}
    (out / "report.json").write_text(json.dumps(data, indent=2, ensure_ascii=False))
    md = [f"Window {size} at scale {scale}, headless at {fps} frames a second; 3 web services on the local test page, a Zalo "
          "stand-in (foot), a Telegram stand-in that draws every frame on the GPU (web/animate.html in a Chromium of its own), "
          "a Slack stand-in that keeps crashing.", "",
          "| Phase | Chathub CPU | Chromium CPU | Apps CPU | Chathub PSS | Chromium PSS | Apps PSS |",
          "| --- | --- | --- | --- | --- | --- | --- |"]
    for name, w in rows:
        c, b, a = w["chathub"], w["chromium"], w["apps"]
        md.append(f"| {name} | {c['cpu_pct']}% | {b['cpu_pct']}% ({b['processes']} proc) | {a['cpu_pct']}% | "
                  f"{c['pss_mib']} MiB | {b['pss_mib']} MiB | {a['pss_mib']} MiB |")
    md += ["", "| Event | Seconds after launch |", "| --- | --- |"]
    md += [f"| `{e}` | {t:.2f} |" for e, t in sorted(sampler.seen.items(), key=lambda x: x[1])]
    md += ["", f"Peak PSS: Chathub {data['peak_pss_mib']['chathub']} MiB, Chromium "
           f"{data['peak_pss_mib']['chromium']} MiB, apps {data['peak_pss_mib']['apps']} MiB.",
           f"Binary: {data['binary_bytes'] / 1e6:.1f} MB as built (debug line tables), "
           + (f"{stripped / 1e6:.1f} MB stripped." if stripped else "strip unavailable."), "",
           "Rune's own frame statistics:", "", "```", *stats, "```"]
    (out / "report.md").write_text("\n".join(md) + "\n")
    return "\n".join(md), rows


def electron_runtime(electron: Path, app: Path, dest: Path) -> Path:
    """The Electron runtime running `app`, never the app packed beside it: zalo-linux's Electron
    has Zalo in resources/app, which Electron runs whatever its command line says. Electron finds
    its resources next to /proc/self/exe, so the binary is linked (or copied) into `dest`, the
    rest symlinked, and resources/app is `app`."""
    src = electron.parent
    dest.mkdir(parents=True)
    for f in src.iterdir():
        if f.name == "resources":
            (dest / "resources").mkdir()
            (dest / "resources" / "app").symlink_to(app)
        elif f.name == electron.name:
            try:
                os.link(f, dest / f.name)
            except OSError:
                shutil.copy2(f, dest / f.name)
        else:
            (dest / f.name).symlink_to(f)
    assert [p.name for p in (dest / "resources").iterdir()] == ["app"]
    return dest / electron.name


AGENT = [sys.executable, "-I", str(HERE / "agent_client.py")]


def cdp_url(env: dict) -> tuple[int, str, str]:
    r = subprocess.run([str(BIN), "--cdp-url"], env=env, capture_output=True, timeout=30)
    print(f"[ui] chathub --cdp-url -> {r.returncode} {r.stdout.decode().strip()[:40]!r}")
    return r.returncode, r.stdout.decode().strip(), r.stderr.decode().strip()


def agents_timeline(start: float, env: dict, out: Path) -> dict:
    """The `agents` scenario's side: an AI agent asks for the address while access is off (t=5),
    drives Messenger once Settings turned it on (t=12), and holds a second connection open that
    turning access off again (t=32.5) must close."""
    at = lambda t: time.sleep(max(0.0, start + t - time.time()))
    got = {}
    at(5.0)
    got["before"] = cdp_url(env)
    at(12.0)
    got["on"] = cdp_url(env)
    url = got["on"][1]
    if got["on"][0] != 0 or not url.startswith("ws://127.0.0.1:"):
        return got
    holder = subprocess.Popen(AGENT + ["hold", url], stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, text=True)
    got["held"] = holder.stdout.readline().strip()
    try:
        r = subprocess.run(AGENT + ["drive", url, str(out)], capture_output=True, text=True, timeout=14)
        got["drive"] = json.loads(r.stdout) if r.returncode == 0 else {"error": r.stderr[-2000:]}
    except subprocess.TimeoutExpired as e:
        steps = (e.stderr or b"").decode(errors="replace").splitlines()[-3:]
        got["drive"] = {"error": f"the agent took more than 14 s, last at {steps}"}
    print(f"[ui] agent: {json.dumps(got['drive'], ensure_ascii=False)}")
    at(35.0)
    got["after"] = cdp_url(env)
    try:
        got["hold"] = json.loads(holder.communicate(timeout=5)[0])
    except (subprocess.TimeoutExpired, json.JSONDecodeError) as e:
        holder.kill()
        got["hold"] = {"error": str(e)}
    got["closed"] = json.loads(subprocess.run(AGENT + ["refused", url], capture_output=True,
                                              text=True, timeout=10).stdout)
    got["closed_at"] = round(time.time() - start, 1)
    return got


def agents_checks(got: dict, log: str, settings: str, clip: Path, expect) -> bool:
    ok = True

    def check(cond, good, bad):
        nonlocal ok
        if cond:
            print(f"ok: {good}")
        else:
            ok = fail(bad)

    rc, _, err = got.get("before", (None, "", ""))
    told = "not allowed" in err or "Chưa cho AI agent" in err  # --lang vi
    check(rc == 1 and told, "--cdp-url refuses while access is off, and says why",
          f"--cdp-url before access was on: {got.get('before')}")
    rc, url, _ = got.get("on", (None, "", ""))
    check(rc == 0 and url.startswith("ws://127.0.0.1:") and "/devtools/browser/" in url,
          "Settings' switch opened a local address", f"--cdp-url once on: {got.get('on')}")
    d = got.get("drive", {})
    check(" 404 " in (d.get("wrong_secret") or ""), "a wrong secret path gets 404",
          f"wrong secret: {d.get('wrong_secret')}")
    check(" 403 " in (d.get("web_page_origin") or ""), "a web page (Origin header) gets 403",
          f"Origin header: {d.get('web_page_origin')}")
    check(d.get("pages") == ["Messenger", "WhatsApp", "X"], "the agent sees the three web services",
          f"pages: {d.get('pages')} ({d})")
    check(d.get("title") == "Messenger", "Runtime.evaluate in Messenger", f"title: {d.get('title')}")
    check("Notify" in d.get("ax_buttons", []), "the accessibility tree (what agent-browser snapshots)",
          f"buttons: {d.get('ax_buttons')}")
    check(d.get("field") == "Agent gõ tiếng Việt", "the agent typed into the page (Vietnamese intact)",
          f"field: {d.get('field')!r}")
    check(d.get("screenshot") == "agent-messenger.png", "Page.captureScreenshot of the open service",
          f"screenshot: {d.get('screenshot')}")
    # Chathub draws no hidden service, except one an agent drives: else this would time out.
    check(d.get("hidden_screenshot") == "ok", f"a screenshot of a service out of sight "
          f"({d.get('hidden_screenshot_s')} s)", f"hidden service: {d.get('hidden_screenshot')}")
    refused = d.get("refused", {})
    # Chathub's own refusal, not some other error from the browser.
    check(refused and all(m.startswith(f"Chathub: {k} ") for k, m in refused.items()),
          f"refused {sorted(refused)}", f"not refused: {refused}")
    check(d.get("same_site_navigate") == "ok", "navigating within the service's own site",
          f"same-site navigate: {d.get('same_site_navigate')}")
    check(d.get("targets_after") == 3, "no tab opened or closed", f"pages after: {d.get('targets_after')}")
    expect("[web] messenger: field Agent gõ tiếng Việt", "Chathub saw the agent's typing")
    expect("[desktop] notify messenger: Lan", "the agent's click reached Chathub's notifications")
    expect("[chathub] AI agents: 127.0.0.1:", "access opened")
    expect("[chathub] AI agents: off", "access closed")
    hold = got.get("hold", {})
    check(isinstance(hold.get("closed_after"), (int, float)), "turning access off closed a connected agent",
          f"held connection: {got.get('held')} -> {hold}")
    check(got.get("closed", {}).get("refused") is True, "and nothing listens on the address any more",
          f"after off: {got.get('closed')}")
    rc, _, err = got.get("after", (None, "", ""))
    check(rc == 1, "--cdp-url refuses again", f"--cdp-url after off: {got.get('after')}")
    check("agentAccess=false" in settings, "settings saved agentAccess=false",
          f"settings lack agentAccess=false:\n{settings}")
    copies = (clip / "copies").read_text().splitlines() if (clip / "copies").exists() else []
    texts = [bytes.fromhex(c.split(" ", 1)[1]).decode() for c in copies if c.startswith("text/plain")]
    check(len(texts) == 1 and "chathub --cdp-url" in texts[0], "example commands copied",
          f"copies: {texts}")
    return ok


def run(name: str, lang: str, keep: bool) -> bool:
    script = HERE / f"{name}.json"
    tmp = Path(tempfile.mkdtemp(prefix=f"chathub-ui-{name}-"))
    label = name if lang == "en" else f"{name}-{lang}"
    if name == "perf":
        label += "-" + "-".join(os.environ.get(k, d) for k, d in [
            ("CHATHUB_TEST_SIZE", "1200x800"), ("CHATHUB_TEST_SCALE", "1"), ("CHATHUB_PERF_FPS", "2")])
    out = ROOT / "tests" / "ui" / "shots" / label
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    page = (HERE / "web" / "index.html").as_uri()
    env = dict(os.environ)
    env.update(
        {
            "DBUS_SESSION_BUS_ADDRESS": "disabled:",
            "CHATHUB_DESKTOP": "log",
            "CHATHUB_LANGUAGE": lang,
            "CHATHUB_SETTINGS": str(tmp / "settings.ini"),
            "CHATHUB_WEB_PROFILE": str(tmp / "web"),
            "CHATHUB_DOWNLOADS": str(tmp / "downloads"),
            "CHATHUB_PROFILE_DIR": str(tmp / "profiles"),
            "CHATHUB_WAYLAND_SOCKET": f"chathub-ui-{os.getpid()}",
            "CHATHUB_INSTANCE_ID": f"dev.chathub.RuneTest{os.getpid()}",
            "CHATHUB_WEB_MESSENGER": page + "#Messenger",
            "CHATHUB_WEB_WHATSAPP": page + "#WhatsApp",
            "CHATHUB_WEB_X": page + "#X",
            # The inbox watches only the pages: never the session bus or the user's own Zalo.
            "CHATHUB_INBOX": "web",
        }
    )
    # Snap Chromium (Ubuntu's) cannot start without a session bus. Only for a machine with no
    # desktop of its own to disturb, such as a test VM.
    # (bin/test has turned the bus off by then, so it is the user's bus at its usual place.)
    if os.environ.get("CHATHUB_TEST_SESSION_BUS") == "1":
        env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={os.environ.get('XDG_RUNTIME_DIR', '')}/bus"
    stand_ins(tmp, env)
    # The test inherits the desktop's WAYLAND_DISPLAY: without this the clipboard bridge would
    # read and write the user's real clipboard. A fake one in a directory takes its place.
    clip = tmp / "clipboard"
    fake_wl = f"{sys.executable} -I {HERE / 'fake_wl.py'} {clip}"
    env["CHATHUB_WL_PASTE"] = f"{fake_wl} paste"
    env["CHATHUB_WL_COPY"] = f"{fake_wl} copy"
    env["CLIP_DIR"] = str(clip)
    subprocess.run(fake_wl.split() + ["set", "text/plain;charset=utf-8", "copied before Chathub started"], check=True)
    (tmp / "downloads").mkdir()
    if name == "sleep":
        # WhatsApp and X sleep after 3 s out of sight; the check runs every 0.5 s.
        (tmp / "settings.ini").write_text("[whatsapp]\nhibernate=true\n[x]\nhibernate=true\n")
        env["CHATHUB_HIBERNATE_MS"] = "3000"
        env["CHATHUB_HIBERNATE_CHECK_MS"] = "500"
    if name in ("input", "agents"):
        env["CHATHUB_DEBUG"] = "1"  # the page's log lines ("[web] messenger: field ...")
    desktop = []
    if name == "inbox":
        env["CHATHUB_DEBUG"] = "1"  # "[web] messenger: notification clicked"
        del env["CHATHUB_INBOX"]
        got = private_desktop(tmp, env)
        if isinstance(got, str):
            print(f"SKIP: {got}")
            shutil.rmtree(tmp, ignore_errors=True)
            return True
        desktop, _ = got
        fake = f"{sys.executable} -I {HERE / 'fake_inbox.py'}"
        notifyd = subprocess.Popen([*fake.split(), "notifyd", str(tmp)], env=env,
                                   stdout=open(tmp / "notifyd.log", "wb"), stderr=subprocess.STDOUT)
        desktop.insert(0, notifyd)
        for _ in range(100):
            if (tmp / "notifyd-ready").exists():
                break
            time.sleep(0.05)
        # The Telegram stand-in sends the apps' notifications through Chathub's bus.
        env["CHATHUB_APP_TELEGRAM"] = (
            f'{tmp}/bin/fake-telegram -T "Telegram (2)" {fake} app {tmp} {env["DBUS_SESSION_BUS_ADDRESS"]}'
        )
        w = tmp / "bin" / "fake-zalo-cli"
        w.write_text(f'#!/bin/sh\nexec {fake} zalo-cli {tmp} "$@"\n')
        w.chmod(0o755)
        env["CHATHUB_ZALO_CLI"] = str(w)
        # A slack-cli that is not signed in: Slack stays with its desktop notifications.
        w = tmp / "bin" / "fake-slack-cli"
        w.write_text(f'#!/bin/sh\nexec {fake} slack-out {tmp} "$@"\n')
        w.chmod(0o755)
        env["CHATHUB_SLACK_CLI_BIN"] = str(w)
        # A telegram-cli with no app set up: Telegram stays with its desktop notifications.
        w = tmp / "bin" / "fake-telegram-cli"
        w.write_text(f'#!/bin/sh\nexec {fake} telegram-out {tmp} "$@"\n')
        w.chmod(0o755)
        env["CHATHUB_TELEGRAM_CLI_BIN"] = str(w)
    if name == "reply":
        # Conversations, history and replies through stand-ins of zalo-cli, slack-cli and
        # telegram-cli; no session bus, so desktop-notify is down.
        del env["CHATHUB_INBOX"]
        env["CHATHUB_DEBUG"] = "1"
        fake = f"{sys.executable} -I {HERE / 'fake_inbox.py'}"
        for tool, var in [("zalo-cli", "CHATHUB_ZALO_CLI"), ("slack-cli", "CHATHUB_SLACK_CLI_BIN"),
                          ("telegram-cli", "CHATHUB_TELEGRAM_CLI_BIN")]:
            w = tmp / "bin" / f"fake-{tool}"
            w.write_text(f'#!/bin/sh\nexec {fake} {tool} {tmp} "$@"\n')
            w.chmod(0o755)
            env[var] = str(w)
    if name == "ime-v1":
        # Zalo's text field: an Electron 22 window (the runtime zalo-linux ships, without Zalo).
        electron = os.environ.get("CHATHUB_TEST_ELECTRON22") or str(
            Path.home() / ".local/share/zalo-linux/current/electron/electron")
        if not Path(electron).exists():
            print(f"SKIP: no Electron 22 at {electron} (set CHATHUB_TEST_ELECTRON22)")
            shutil.rmtree(tmp, ignore_errors=True)
            return True
        electron = str(electron_runtime(Path(electron), HERE / "v1app", tmp / "electron22-runtime"))
        env["CHATHUB_APP_ZALO"] = (
            f"{electron} --user-data-dir={tmp}/electron22 --no-sandbox --ozone-platform=wayland "
            f"--enable-features=UseOzonePlatform --enable-wayland-ime")
        clip.mkdir(exist_ok=True)
    if name in ("zalo", "slack"):
        why = zalo_home(tmp, env, slack=name == "slack")
        if why:
            print(f"SKIP: {why}: the scenario needs a PATH without the real tools")
            shutil.rmtree(tmp, ignore_errors=True)
            return True
    if name == "appearance":
        got = private_desktop(tmp, env)
        if isinstance(got, str):
            print(f"SKIP: {got}")
            shutil.rmtree(tmp, ignore_errors=True)
            return True
        desktop, portal = got
        env["CHATHUB_DEBUG"] = "1"  # the page's log lines ("[web] messenger: scheme ...")
        (tmp / "settings.ini").write_text("[General]\ncurrent=messenger\nappearance=system\n")
    scale, size = "1", "1200x800"
    if name == "fit":
        # A 2560x1440 monitor at 1.25x and a zoomed web service: the page still fits its pane.
        (tmp / "settings.ini").write_text("[messenger]\nzoom=0.9\n")
        scale, size = "1.25", os.environ.get("CHATHUB_TEST_SIZE", "2048x1100")
    fps = "2"
    if name == "perf":
        size = os.environ.get("CHATHUB_TEST_SIZE", size)
        scale = os.environ.get("CHATHUB_TEST_SCALE", scale)
        fps = os.environ.get("CHATHUB_PERF_FPS", "2")
        env["RUNE_GPU_LOG"] = "1"  # the report names the GPU the numbers were taken on
        app = perf_gpu_app(tmp)
        if not app:
            sys.exit("perf needs Chromium (or CHATHUB_PERF_GPU_APP) for its GPU app")
        env["CHATHUB_APP_TELEGRAM"] = app
    if name == "gpu":
        app = gpu_app(tmp, "gpu.html")
        if not app:
            print("SKIP: no Chromium for the GPU app")
            shutil.rmtree(tmp, ignore_errors=True)
            return True
        env["CHATHUB_APP_TELEGRAM"] = app
        env["CHATHUB_DEBUG"] = "1"  # "[comp] surface N: dmabuf DrmFourcc(AR24) ..., read by Rune"
    if name == "drop":
        app = gpu_app(tmp, "drop.html")
        if not app:
            print("SKIP: no Chromium for the desktop app")
            shutil.rmtree(tmp, ignore_errors=True)
            return True
        env["CHATHUB_APP_TELEGRAM"] = app
        env["CHATHUB_DEBUG"] = "1"  # the page's log lines ("[web] messenger: got ...")
        # The script drags files by their full paths, in this run's own directory.
        files = tmp / "files"
        files.mkdir()
        for f, content in [("Ảnh #1 100%.txt", "xin chào"), ("b.txt", "second"), ("quick.txt", "at once"),
                           ("left.txt", "never dropped"), ("unwanted.txt", "nobody takes this")]:
            (files / f).write_text(content)
        text = script.read_text().replace("@FILES@", str(files))
        script = tmp / "drop.json"
        script.write_text(text)
    args =[str(BIN), "--realtime", "--script", str(script), "--size", size, "--scale", scale,
            "--fps", fps, "--duration", "auto"]
    if name != "perf":
        # Writing a PNG every frame costs Chathub's process CPU: perf runs without screenshots.
        args += ["--out", str(out)]
    print(f"[ui] {name} ({lang}): {' '.join(args)}")
    start = time.time()
    logfile = open(out / "log.txt", "wb")
    proc = subprocess.Popen(args, env=env, stdout=logfile, stderr=subprocess.STDOUT)
    sampler = Sampler(proc, out / "log.txt", start, PERF_EVENTS) if name == "perf" else None
    commands = []
    if name == "smoke":
        # zalo-cli's commands, from another process while Chathub runs.
        for at, cmd in [(9.0, "--state"), (9.5, "--stop"), (10.5, "--state"), (11.0, "--start")]:
            time.sleep(max(0.0, start + at - time.time()))
            r = subprocess.run([str(BIN), cmd, "telegram"], env=env, capture_output=True, timeout=30)
            commands.append((cmd, r.returncode, r.stdout.decode().strip(), r.stderr.decode().strip()))
            print(f"[ui] chathub {cmd} telegram -> {r.returncode} {r.stdout.decode().strip()!r}")
    if name == "input":
        # Someone copies on the desktop while Chathub runs.
        time.sleep(max(0.0, start + 11.0 - time.time()))
        subprocess.run(fake_wl.split() + ["set", "text/plain;charset=utf-8", "Dán từ desktop 🌸"], check=True)
        # The app that copied restarts: its copy must still paste, from the desktop.
        for at, cmd in [(35.5, "--stop"), (37.5, "--start")]:
            time.sleep(max(0.0, start + at - time.time()))
            r = subprocess.run([str(BIN), cmd, "zalo"], env=env, capture_output=True, timeout=30)
            commands.append((cmd, r.returncode, r.stdout.decode().strip(), r.stderr.decode().strip()))
            print(f"[ui] chathub-rune {cmd} zalo -> {r.returncode} {r.stdout.decode().strip()!r}")
    agent = {}
    if name == "agents":
        agent = agents_timeline(start, env, out)
    if name == "appearance":
        # The desktop turns light while Chathub follows it, then flips twice while Chathub is
        # set to dark: the apps must not hear those.
        import signal
        for at, sig in [(8.0, signal.SIGUSR2), (15.5, signal.SIGUSR1), (16.5, signal.SIGUSR2)]:
            time.sleep(max(0.0, start + at - time.time()))
            portal.send_signal(sig)
    inbox_cli = {}
    if name == "inbox":
        # chathub --inbox from another process while Chathub runs.
        time.sleep(max(0.0, start + 16.5 - time.time()))
        for key, extra in [("text", []), ("json", ["--json"]), ("status", ["--status"]),
                           ("zalo", ["zalo"])]:
            r = subprocess.run([str(BIN), "--inbox", *extra], env=env, capture_output=True, timeout=30)
            inbox_cli[key] = (r.returncode, r.stdout.decode(), r.stderr.decode())
            print(f"[ui] chathub --inbox {' '.join(extra)} -> {r.returncode}\n{r.stdout.decode()}", end="")
    try:
        proc.wait(timeout=240)
    except subprocess.TimeoutExpired:
        proc.kill()
    logfile.close()
    for p in desktop:
        p.terminate()
        try:
            p.wait(timeout=5)
        except subprocess.TimeoutExpired:
            p.kill()
    log = (out / "log.txt").read_text(errors="replace")
    print(f"[ui] exit {proc.returncode} after {time.time() - start:.1f}s, log in {out / 'log.txt'}")
    time.sleep(1.0)
    ok = proc.returncode == 0 or fail(f"exit code {proc.returncode}")
    if name == "smoke":
        got = [(c, rc, o) for c, rc, o, _ in commands]
        # A stop is asynchronous: the reply may still say running; the next --state says stopped.
        want = [("--state", 0, "running"), ("--state", 0, "stopped")]
        stop_ok = commands[1][1] == 0 and commands[1][2] in ("running", "stopped")
        if [got[0], got[2]] != want or not stop_ok or commands[3][1] != 0 or commands[3][2] not in ("starting", "running"):
            ok = fail(f"control commands: {commands}")
        else:
            print(f"ok: --state/--stop/--start answered {[c[2] for c in commands]}")

    left = leftovers(tmp)
    if left:
        ok = fail("processes left behind:\n  " + "\n  ".join(left))
        for line in left:
            try:
                os.kill(int(line.split()[0]), 15)
            except OSError:
                pass

    def expect(text, why):
        nonlocal ok
        if text not in log:
            ok = fail(f"{why}: no {text!r} in the log")
        else:
            print(f"ok: {why}")

    settings = (tmp / "settings.ini").read_text() if (tmp / "settings.ini").exists() else ""
    if name == "smoke":
        expect("[chathub] zalo window", "Zalo stand-in mapped")
        expect("[chathub] telegram window", "Telegram stand-in mapped")
        expect("[chathub] messenger window", "Messenger page mapped")
        expect("[chathub] messenger icon", "the page's icon reached the sidebar")
        expect("[chathub] slack crashed", "Slack's crash loop detected")
        expect("[desktop] open https://example.org/", "external link sent to the system browser")
        done = "Đã tải xong" if lang == "vi" else "Download finished"
        expect(f"{done}: chathub-test.txt", "download reported")
        if not list((tmp / "downloads").glob("chathub-test*.txt")):
            ok = fail("the download is not in the downloads folder")
        else:
            print("ok: file downloaded")
        # doNotDisturb: a click in the middle of its line in Settings, not on the switch.
        for key in ["appearance=light", "splitRatio=0.3", "current=zalo", "doNotDisturb=true"]:
            if key not in settings:
                ok = fail(f"settings lack {key!r}:\n{settings}")
            else:
                print(f"ok: settings saved {key}")
        # The click on Telegram's Notifications switch in Settings.
        ini = configparser.ConfigParser(interpolation=None)
        ini.read_string(settings)
        if ini.get("telegram", "notifications", fallback=None) != "false":
            ok = fail(f"the Settings switch did not turn Telegram's notifications off:\n{settings}")
        else:
            print("ok: a switch in Settings saved telegram notifications=false")
    if name == "links":
        # Messenger's link shim: the link itself goes out, the shim page never loads inside.
        expect("[desktop] open https://example.com/shared?a=1&b=2", "shim link opened as its target")
        if "[desktop] open https://l.messenger.com" in log:
            ok = fail("the shim page itself was sent to the browser")
        # A popup kept inside (a page of the service's own) whose next page is elsewhere.
        expect("[desktop] open https://example.net/after-redirect", "popup that leaves sent to the browser")
        # A Facebook post shared in a Messenger chat.
        expect("[desktop] open https://www.facebook.com/share/v/chathubtest/", "Facebook post sent to the browser")
    if name == "signin":
        expect("[chathub] x clean sign-in", "the menu started a clean sign-in for X")
        # Ended once by the paused pane's button, once by "Finish signing in" in the menu.
        overs = log.count("[chathub] clean sign-in over")
        if overs != 2:
            ok = fail(f"{overs} clean sign-ins ended, not 2 (pane button, then menu)")
        else:
            print("ok: the pane's button and the menu each ended a clean sign-in")
        # The window of the browser without the DevTools pipe went to X's pane.
        started = log.find("[chathub] x clean sign-in")
        if started < 0 or "[chathub] x window" not in log[started:]:
            ok = fail("the clean sign-in's window never reached X's pane")
        else:
            print("ok: the clean browser's window showed in X's pane")
    if name == "sleep":
        expect("[chathub] whatsapp asleep", "WhatsApp fell asleep")
        expect("[chathub] x asleep", "X fell asleep")
        expect("want native=[\"zalo\", \"slack\", \"telegram\"] web=[\"messenger\"]", "asleep services stopped")
        expect("[chathub] whatsapp window", "WhatsApp woke up when opened")
    if name == "appearance":
        def in_order(prefix, want, why):
            nonlocal ok
            got = [line.split(prefix, 1)[1].strip() for line in log.splitlines() if prefix in line]
            # Repeats of the same look (a page loaded again) are fine; the order of changes is not.
            changes = [g for i, g in enumerate(got) if i == 0 or g != got[i - 1]]
            if changes != want:
                ok = fail(f"{why}: {changes}, not {want}")
            else:
                print(f"ok: {why}: {' -> '.join(want)}")
        in_order("[chathub] appearance ", ["dark (system)", "light (system)", "dark (dark)", "light (system)"],
                 "Chathub follows the desktop, then the choice, then the desktop again")
        in_order("messenger: scheme ", ["dark", "light", "dark", "light"],
                 "the web page's prefers-color-scheme follows Chathub")
        heard = (tmp / "telegram-bus").read_text().splitlines() if (tmp / "telegram-bus").exists() else []
        want = ["start 1 all 1", "changed 2 read 2 all 2", "changed 1 read 1 all 1", "changed 2 read 2 all 2"]
        if heard != want:
            ok = fail(f"the desktop app on Chathub's bus heard {heard}, not {want}")
        else:
            print("ok: the desktop app heard the desktop, then Chathub's dark (not the desktop's flips), "
                  "then the desktop again; ReadOne and ReadAll agree each time")
        if "appearance=system" not in settings:
            ok = fail(f"settings lack appearance=system:\n{settings}")
        else:
            print("ok: settings saved appearance=system")
    if name == "input":
        expect("[clipboard] desktop copy: text/plain;charset=utf-8", "the desktop's copy offered to the apps")
        expect("[clipboard] app copy: text/plain;charset=utf-8", "the app's copy taken for the desktop")
        copies = (clip / "copies").read_text() if (clip / "copies").exists() else ""
        want = ["text/plain;charset=utf-8 " + t.encode().hex() for t in ["Tôi copy từ app", "Copy rồi tắt app"]]
        if copies.splitlines() != want:
            # Each copy exactly once: no echo loop with the desktop.
            ok = fail(f"the desktop did not get the app's copies once each: {copies!r}")
        else:
            print("ok: copy in the app -> desktop clipboard, once each (Vietnamese intact)")
        orphan = (clip / "orphan").read_text() if (clip / "orphan").exists() else None
        if orphan != "Copy rồi tắt app":
            ok = fail(f"pasted after the app that copied restarted: {orphan!r}")
        else:
            print("ok: the app that copied restarted -> its copy still pastes (from the desktop)")
        expect("[clipboard] the app that copied is gone", "the desktop's copy stood in for the gone app's")
        if [c[1] for c in commands] != [0, 0]:
            ok = fail(f"control commands: {commands}")
        pasted = (clip / "pasted").read_text() if (clip / "pasted").exists() else None
        if pasted != "Dán từ desktop 🌸":
            ok = fail(f"pasted into the app: {pasted!r}")
        else:
            print("ok: copy on the desktop -> pasted in the app (Vietnamese and emoji intact)")
        typed = (clip / "typed").read_text() if (clip / "typed").exists() else None
        if typed != "Việt Nam":
            ok = fail(f"the input method's text in the native app: {typed!r}")
        else:
            print("ok: input method -> native app (text-input v3): 'Việt Nam'")
        expect("messenger: composing Chà", "the web page saw the composition (preedit)")
        expect("messenger: field Chào bạn \n","input method -> web page (Chromium text-input v3)")
        expect("messenger: field Chào bạn Dán từ desktop 🌸", "copy on the desktop -> pasted in the web page")
    if name == "ime-v1":
        read = lambda f: (clip / f).read_text().splitlines() if (clip / f).exists() else []
        if "Tiế" not in read("v1-composing"):
            ok = fail(f"Electron 22 saw no composition: {read('v1-composing')}")
        else:
            print("ok: input method preedit -> Electron 22 (text-input v1)")
        if read("v1-typed")[-1:] != ["Tiếng Việt"]:
            ok = fail(f"Electron 22's field: {read('v1-typed')}")
        else:
            print("ok: input method commit -> Electron 22 (text-input v1): 'Tiếng Việt'")
    if name == "zalo":
        home = tmp / "home"
        src = home / ".local/share/zalo-linux/current"
        for tool in ("zalo-cli", "zalo-mcp"):
            w = home / ".local/bin" / tool
            if not (os.access(w, os.X_OK) and f"/clients/{tool}.mjs" in w.read_text()):
                ok = fail(f"{w} is not a wrapper for {tool}")
            else:
                print(f"ok: {tool} installed in ~/.local/bin")
        for conf in (".claude", ".claude-work"):
            links = {s: home / conf / "skills" / s for s in ZALO_SKILLS}
            bad = [s for s, l in links.items() if not l.is_symlink() or Path(os.readlink(l)) != src / "skills" / s]
            if bad:
                ok = fail(f"skills not linked into ~/{conf}/skills: {bad}")
            else:
                print(f"ok: skills linked into ~/{conf}/skills")
        for config in (home / ".claude.json", home / ".claude-work" / ".claude.json"):
            data = json.loads(config.read_text()) if config.exists() else {}
            if data.get("mcpServers", {}).get("zalo", {}).get("command") != str(home / ".local/bin/zalo-mcp"):
                ok = fail(f"no zalo MCP server in {config}: {data}")
            else:
                print(f"ok: MCP server added to {config.relative_to(home)}")
        calls = (tmp / "claude-calls").read_text().splitlines() if (tmp / "claude-calls").exists() else []
        if len(calls) != 2:
            ok = fail(f"claude mcp add ran {len(calls)} times, not once per config: {calls}")
        copies = (clip / "copies").read_text().splitlines() if (clip / "copies").exists() else []
        texts = [bytes.fromhex(c.split(" ", 1)[1]).decode() for c in copies if c.startswith("text/plain")]
        if len(texts) != 1 or not texts[0].startswith("zalo-cli status"):
            ok = fail(f"the example commands did not reach the clipboard: {copies}")
        else:
            print("ok: example commands copied to the desktop clipboard")
    if name == "slack":
        home = tmp / "home"
        bundle = tmp / "lib/chathub/slack-cli"
        cli = home / ".local/bin/slack-cli"
        if not cli.is_symlink() or Path(os.readlink(cli)) != bundle / "slack-cli":
            ok = fail(f"{cli} is not a link to the slack-cli Chathub came with")
        else:
            print("ok: slack-cli linked into ~/.local/bin")
        for conf in (".claude", ".claude-work"):
            link = home / conf / "skills/slack"
            if not link.is_symlink() or Path(os.readlink(link)) != bundle / "skills/slack":
                ok = fail(f"the slack skill is not linked into ~/{conf}/skills")
            else:
                print(f"ok: the slack skill linked into ~/{conf}/skills")
        for config in (home / ".claude.json", home / ".claude-work" / ".claude.json"):
            data = json.loads(config.read_text()) if config.exists() else {}
            server = data.get("mcpServers", {}).get("slack", {})
            if server.get("command") != str(cli) or server.get("args") != ["mcp"]:
                ok = fail(f"no slack MCP server in {config}: {data}")
            else:
                print(f"ok: MCP server 'slack-cli mcp' added to {config.relative_to(home)}")
        calls = (tmp / "claude-calls").read_text().splitlines() if (tmp / "claude-calls").exists() else []
        if len(calls) != 2:
            ok = fail(f"claude mcp add ran {len(calls)} times, not once per config: {calls}")
        runs = (tmp / "lib/chathub/slack-cli-calls").read_text().splitlines() \
            if (tmp / "lib/chathub/slack-cli-calls").exists() else []
        if not runs or set(runs) != {"status --json"}:
            ok = fail(f"the card did not ask slack-cli who is signed in: {runs}")
        else:
            print(f"ok: the card asked slack-cli status --json ({len(runs)}x)")
        copies = (clip / "copies").read_text().splitlines() if (clip / "copies").exists() else []
        texts = [bytes.fromhex(c.split(" ", 1)[1]).decode() for c in copies if c.startswith("text/plain")]
        if len(texts) != 1 or not texts[0].startswith("slack-cli status"):
            ok = fail(f"the example commands did not reach the clipboard: {copies}")
        else:
            print("ok: example commands copied to the desktop clipboard")

    # The inbox's feed and status sit beside the control socket; read, then removed.
    runtime = Path(os.environ.get("XDG_RUNTIME_DIR") or tempfile.gettempdir())
    socket = env["CHATHUB_WAYLAND_SOCKET"]
    feed_file = runtime / f"{socket}.inbox.jsonl"
    feed = [json.loads(l) for l in feed_file.read_text().splitlines()] if feed_file.exists() else []
    if feed_file.exists() and feed_file.stat().st_mode & 0o777 != 0o600:
        ok = fail(f"the inbox feed is not private: {oct(feed_file.stat().st_mode)}")
    for f in (feed_file, runtime / f"{socket}.inbox.json"):
        f.unlink(missing_ok=True)
    if name == "smoke":
        got = [(m["service"], m["adapter"], m["chat"], m["text"]) for m in feed]
        if got != [("messenger", "web-notify", "Lan", "Tối nay đi ăn không?")]:
            ok = fail(f"the page's notification is not the one inbox message: {got}")
        else:
            print("ok: the page's notification reached the inbox")
    if name == "inbox":
        # The feed as `chathub --inbox --json` printed it while Chathub ran, before the Settings
        # switch turned Zalo off.
        rc, text, _ = inbox_cli.get("json", (None, "", ""))
        running = [json.loads(l) for l in text.splitlines()] if rc == 0 else []
        got = sorted((m["service"], m["adapter"], m["chat"], m["sender"] or "", m["text"], m["outgoing"])
                     for m in running)
        want = sorted([
            ("zalo", "zalo-cli", "Gia đình", "Hà", "Tối nay về ăn cơm nhé", False),
            ("zalo", "zalo-cli", "Gia đình", "", "Dạ", True),
            ("telegram", "desktop-notify", "Nhóm Dev", "", "Bình: deploy xong & chạy rồi", False),
            ("slack", "desktop-notify", "#dev", "", "Slack inside Chathub", False),
            ("messenger", "web-notify", "Lan", "", "Tối nay đi ăn không?", False),
        ])
        if got != want:
            ok = fail("the inbox did not keep exactly the expected messages:\n  "
                      + "\n  ".join(map(str, got)))
        else:
            print("ok: inbox kept Zalo (zalo-cli), Telegram (its notification through Chathub's bus, markup "
                  "gone), a Slack inside Chathub and the page's notification; left out a Slack outside "
                  "Chathub, Zalo's duplicate, Chromium's and Chathub's own")
        shown = (tmp / "desktop-notifications").read_text().splitlines() \
            if (tmp / "desktop-notifications").exists() else []
        if len(shown) != 6:
            ok = fail(f"the desktop did not get all six notifications: {shown}")
        else:
            print("ok: the desktop still got every notification (the proxy only listens)")
        expect("[inbox] zalo-cli up", "zalo-cli adapter up")
        expect("[inbox] desktop-notify up", "desktop-notify adapter up")
        expect("[inbox] web-notify up", "web-notify adapter up")
        expect("[web] messenger: notification clicked", "opening the message clicked the page's notification")
        calls = (tmp / "inbox-calls").read_text() if (tmp / "inbox-calls").exists() else ""
        if "zalo-cli watch --json ZALO_AUTOSTART=0" not in calls:
            ok = fail(f"zalo-cli was not run as watch --json with ZALO_AUTOSTART=0: {calls!r}")
        else:
            print("ok: zalo-cli runs as watch --json and never starts Zalo")
        rc, text, _ = inbox_cli.get("text", (None, "", ""))
        lines = text.splitlines()
        if rc != 0 or len(lines) != 5 or not any("zalo      Gia đình · Hà: Tối nay về ăn cơm nhé" in l for l in lines) \
                or not any("Gia đình · me: Dạ" in l for l in lines):
            ok = fail(f"chathub --inbox printed: {inbox_cli.get('text')}")
        else:
            print("ok: chathub --inbox lists the five messages")
        # Zalo turned off in Settings: its messages left the feed, the others stayed.
        if [m["key"] for m in feed] != [m["key"] for m in running if m["service"] != "zalo"]:
            ok = fail(f"turning Zalo off did not leave the others only: {[m['key'] for m in feed]}")
        else:
            print("ok: turning Zalo off in Settings took its messages out of the feed")
        rc, text, _ = inbox_cli.get("zalo", (None, "", ""))
        if rc != 0 or len(text.splitlines()) != 2:
            ok = fail(f"chathub --inbox zalo printed: {inbox_cli.get('zalo')}")
        else:
            print("ok: chathub --inbox zalo shows only Zalo")
        rc, text, _ = inbox_cli.get("status", (None, "", ""))
        status = {l.split()[0]: l for l in text.splitlines() if l.strip()}
        if rc != 0 or "watches: zalo" not in status.get("zalo-cli", "") \
                or "watches: slack, telegram" not in status.get("desktop-notify", "") \
                or "watches: messenger, whatsapp, x" not in status.get("web-notify", "") \
                or "not signed in to Slack" not in status.get("slack-cli", "") \
                or "no Telegram app set up" not in status.get("telegram-cli", ""):
            ok = fail(f"chathub --inbox --status printed: {inbox_cli.get('status')}")
        else:
            print("ok: chathub --inbox --status: zalo-cli has Zalo, desktop-notify Slack and Telegram "
                  "(slack-cli is down: not signed in; telegram-cli is down: no app set up)")
        ini = configparser.ConfigParser(interpolation=None)
        ini.read_string(settings)
        if ini.get("zalo", "inbox", fallback=None) != "false":
            ok = fail(f"the Inbox switch in Settings did not save zalo inbox=false:\n{settings}")
        else:
            print("ok: the Inbox switch in Settings saved zalo inbox=false")
    if name == "reply":
        expect("[inbox] zalo-cli up", "zalo-cli adapter up")
        expect("[inbox] slack-cli up", "slack-cli adapter up")
        expect("[inbox] telegram-cli up", "telegram-cli adapter up")
        calls = (tmp / "inbox-calls").read_text().splitlines() if (tmp / "inbox-calls").exists() else []
        zenv = "ZALO_AUTOSTART=0 ZALO_CHATHUB=0"
        tg_read = "telegram-cli --json read -n 50 -- -1001234"
        want_calls = [f"zalo-cli watch --json {zenv}", "slack-cli --json watch",
                      "telegram-cli --json watch",
                      f"zalo-cli read g42 -n 50 --json {zenv}", f"zalo-cli send g42 - {zenv}",
                      "slack-cli -w dsAI --json read C42 -n 50", "slack-cli -w dsAI send C42 -",
                      tg_read, "telegram-cli send -- -1001234 -"]
        missing = [c for c in want_calls if c not in calls]
        if missing:
            ok = fail(f"zalo-cli / slack-cli / telegram-cli were not run as expected; missing {missing} in {calls}")
        else:
            print("ok: history read with `zalo-cli read g42 -n 50 --json`, `slack-cli -w dsAI --json "
                  "read C42 -n 50` and `telegram-cli --json read -n 50 -- -1001234` (a group's id "
                  "starts with -), replies sent with `send <chat> -` (Zalo never started)")
        rereads = (calls.count(f"zalo-cli read g42 -n 50 --json {zenv}"),
                   calls.count("slack-cli -w dsAI --json read C42 -n 50"), calls.count(tg_read))
        if min(rereads) < 2:
            ok = fail(f"the history was not read again after a reply went: {rereads}")
        else:
            print("ok: each conversation's history was read again after its reply went")
        sent_file = tmp / "sent"
        sent = [json.loads(l) for l in sent_file.read_text().splitlines()] if sent_file.exists() else []
        got = [(s["service"], s["chat"], s["text"]) for s in sent]
        want = [("zalo", "g42", "Dạ, con về liền\n7h nhe"), ("slack", "C42", "ok, deploy roi"),
                ("telegram", "-1001234", "8h tối nhé")]
        if got != want:
            ok = fail(f"the stand-ins did not get exactly the replies typed: {got}")
        else:
            print("ok: the replies reached the stand-ins on stdin, the Zalo one in two lines with "
                  "Vietnamese from the input method, written, left for Slack and back; the failed "
                  "one was not kept")
        expect("[inbox] history for an earlier pick dropped",
               "Zalo's history, answering after Slack was picked, was not shown under Slack")
        expect("[inbox] reply not sent: error: not_in_channel",
               "a reply Slack refused is reported, with slack-cli's reason")

    if name == "agents":
        ok = agents_checks(agent, log, settings, clip, expect) and ok

    if name == "perf":
        sampler.thread.join(timeout=5)
        expect("[chathub] zalo window", "Zalo stand-in mapped")
        expect("[chathub] messenger window", "Messenger page mapped")
        text, rows = perf_report(sampler, log, out, size, scale, fps)
        print(text)
        missing = [w for w, _, _ in PERF_WINDOWS if w not in dict(rows)]
        if missing:
            ok = fail(f"no samples for {missing}")

    # Rune writes a frame every 1/fps s; keep the one at each mark, named after it.
    marks = json.loads(script.read_text()) if name != "perf" else []
    for m in marks:
        if m.get("type") != "mark" or m["name"] == "99-end":
            continue
        frame = out / f"frame_{int(round(m['t'] * 2)):04d}.png"
        if frame.exists():
            frame.rename(out / f"{m['name']}.png")
        else:
            ok = fail(f"no screenshot for mark {m['name']}")

    if name == "gpu":
        expect("[chathub] telegram window", "the GPU app mapped")
        copy = os.environ.get("CHATHUB_DMABUF_COPY") == "1"
        how = "copied" if copy else "read by Rune"
        # "[comp] surface 2: dmabuf DrmFourcc(AR24) 1136x800, read by Rune"
        if not any(line.startswith("[comp] surface ") and "dmabuf DrmFourcc(AR24)" in line and line.endswith(how)
                   for line in log.splitlines()):
            ok = fail(f"no ARGB8888 dmabuf {how} in the log")
        else:
            print(f"ok: the GPU app's ARGB8888 dmabufs are {how}")
        if not copy:
            expect("[comp] Rune reads the apps' buffers on its GPU", "Rune reads the buffers itself")
        if "could not read" in log or "; copying it" in log or "another GPU" in log:
            ok = fail("Rune fell back to the CPU copy")
        # The pane (right of the sidebar, below nothing): its left half red and right half blue,
        # swapped by the click, back by the next. Points near the top, middle and bottom of each half
        # catch a wrong stride or offset as well as swapped colour channels.
        red, blue = (0xe0, 0x10, 0x20), (0x20, 0x40, 0xc0)
        for mark, left, right in [("01-gpu-app", red, blue), ("02-gpu-app-swapped", blue, red),
                                  ("03-gpu-app-back", red, blue)]:
            shot = out / f"{mark}.png"
            if not shot.exists():
                continue
            w, h, rgb = png_pixels(shot)
            x0, x1 = GPU_PANE_LEFT * w // 1200, w
            wrong = []
            for y in (h * 15 // 100, h // 2, h * 85 // 100):
                for x, want in ((x0 + (x1 - x0) // 4, left), (x0 + (x1 - x0) * 3 // 4, right)):
                    got = rgb(x, y)
                    if any(abs(g - c) > 8 for g, c in zip(got, want)):
                        wrong.append(f"({x},{y}) {got} not {want}")
            if wrong:
                ok = fail(f"{mark}: " + "; ".join(wrong))
            else:
                print(f"ok: {mark} shows the GPU app's colours in place")
    if name == "drop":
        expect("[web] messenger: got Ảnh #1 100%.txt = xin chào", "the page got the file and read it")
        expect("[web] messenger: got b.txt = second", "and the second one of the same drag")
        expect("[web] messenger: got quick.txt = at once", "a drop made as soon as the drag came in")
        got = [line for line in log.splitlines() if line.startswith("[web] messenger: got ")]
        if len(got) != 3:
            ok = fail(f"the page got other files than the three dropped on it: {got}")
        else:
            print("ok: a drag that left and a drop outside the page's box brought nothing")
        expect("[web] messenger: files gone", "the page heard the drag leave")
        expect("[web] messenger: field still here", "the page is still there after a drop it does not take, "
               "and the pointer and keyboard work in it")
        for mark, want, what in [("03-app", (0xe0, 0x10, 0x20), "waits for a file"),
                                 ("04-app-files-over", (0xe0, 0xc0, 0x20), "hears the files over it"),
                                 ("05-app-got-file", (0x20, 0xc0, 0x40), "got the file and read it")]:
            shot = out / f"{mark}.png"
            if not shot.exists():
                continue
            w, h, rgb = png_pixels(shot)
            got = rgb(w // 2, h // 2)
            if any(abs(g - c) > 8 for g, c in zip(got, want)):
                ok = fail(f"{mark}: the desktop app is {got}, not {want}")
            else:
                print(f"ok: the desktop app {what}")
    for f in out.glob("frame_*.png"):
        f.unlink()
    if keep:
        print(f"[ui] kept {tmp}")
    else:
        shutil.rmtree(tmp, ignore_errors=True)
    print("PASS" if ok else "FAILED")
    return ok


def main():
    args = sys.argv[1:]
    names = [a for a in args if not a.startswith("--") and a not in ("vi", "en")] or ["smoke"]
    lang = "vi" if "--lang" in args and args[args.index("--lang") + 1] == "vi" else "en"
    keep = "--keep" in args
    try:
        results = [run(n, lang, keep) for n in names]
    finally:
        # Rune's single-instance lock and socket outlive the test's instance id: remove them.
        runtime = os.environ.get("XDG_RUNTIME_DIR")
        if runtime:
            for f in Path(runtime).glob(f"rune-instance-dev.chathub.RuneTest{os.getpid()}.*"):
                f.unlink(missing_ok=True)
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
