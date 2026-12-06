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
  python3 -I tests/ui/run.py sleep     services fall asleep out of sight and wake when opened
  python3 -I tests/ui/run.py fit       a web page fits its pane at 1.25x (CHATHUB_TEST_SIZE=WxH)
  python3 -I tests/ui/run.py input     clipboard both ways, input method into foot and a web page
  python3 -I tests/ui/run.py ime-v1    input method into Electron 22 (Zalo's text-input v1)
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent  # rune/
BIN = ROOT / "target" / "release" / "chathub-rune"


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


def run(name: str, lang: str, keep: bool) -> bool:
    script = HERE / f"{name}.json"
    tmp = Path(tempfile.mkdtemp(prefix=f"chathub-ui-{name}-"))
    out = ROOT / "tests" / "ui" / "shots" / (name if lang == "en" else f"{name}-{lang}")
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
        }
    )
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
    if name == "input":
        env["CHATHUB_DEBUG"] = "1"  # the page's log lines ("[web] messenger: field ...")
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
    scale, size = "1", "1200x800"
    if name == "fit":
        # A 2560x1440 monitor at 1.25x and a zoomed web service: the page still fits its pane.
        (tmp / "settings.ini").write_text("[messenger]\nzoom=0.9\n")
        scale, size = "1.25", os.environ.get("CHATHUB_TEST_SIZE", "2048x1100")
    args = [str(BIN), "--realtime", "--script", str(script), "--size", size, "--scale", scale,
            "--fps", "2", "--duration", "auto", "--out", str(out)]
    print(f"[ui] {name} ({lang}): {' '.join(args)}")
    start = time.time()
    logfile = open(out / "log.txt", "wb")
    proc = subprocess.Popen(args, env=env, stdout=logfile, stderr=subprocess.STDOUT)
    commands = []
    if name == "smoke":
        # zalo-cli's commands, from another process while Chathub runs.
        for at, cmd in [(9.0, "--state"), (9.5, "--stop"), (10.5, "--state"), (11.0, "--start")]:
            time.sleep(max(0.0, start + at - time.time()))
            r = subprocess.run([str(BIN), cmd, "telegram"], env=env, capture_output=True, timeout=30)
            commands.append((cmd, r.returncode, r.stdout.decode().strip(), r.stderr.decode().strip()))
            print(f"[ui] chathub-rune {cmd} telegram -> {r.returncode} {r.stdout.decode().strip()!r}")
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
    try:
        proc.wait(timeout=240)
    except subprocess.TimeoutExpired:
        proc.kill()
    logfile.close()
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
        for key in ["lightMode=true", "splitRatio=0.3", "current=zalo"]:
            if key not in settings:
                ok = fail(f"settings lack {key!r}:\n{settings}")
            else:
                print(f"ok: settings saved {key}")
    if name == "sleep":
        expect("[chathub] whatsapp asleep", "WhatsApp fell asleep")
        expect("[chathub] x asleep", "X fell asleep")
        expect("want native=[\"zalo\", \"slack\", \"telegram\"] web=[\"messenger\"]", "asleep services stopped")
        expect("[chathub] whatsapp window", "WhatsApp woke up when opened")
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

    # Rune writes a frame every 1/fps s; keep the one at each mark, named after it.
    marks = json.loads(script.read_text())
    for m in marks:
        if m["type"] != "mark" or m["name"] == "99-end":
            continue
        frame = out / f"frame_{int(round(m['t'] * 2)):04d}.png"
        if frame.exists():
            frame.rename(out / f"{m['name']}.png")
        else:
            ok = fail(f"no screenshot for mark {m['name']}")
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
    results = [run(n, lang, keep) for n in names]
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
