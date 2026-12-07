"""Stand-ins for the inbox scenario, on the test's private session bus (run.py's private_desktop).

  fake_inbox.py notifyd <tmp>             the desktop's notification server: owns
                                          org.freedesktop.Notifications, writes each Notify to
                                          <tmp>/desktop-notifications, then <tmp>/notifyd-ready
  fake_inbox.py app <tmp> <bus address>   the Telegram stand-in's program: sends desktop
                                          notifications through Chathub's bus proxy (its
                                          DBUS_SESSION_BUS_ADDRESS) as Telegram, Slack, Zalo,
                                          Chromium and Chathub would, and one as a Slack outside
                                          Chathub straight to <bus address>
  fake_inbox.py zalo-cli <tmp> watch --json   two messages, as zalo-cli watch --json prints them
  fake_inbox.py zalo-cli <tmp> read g42 -n N --json   the chat's history, with what was sent,
                                          after 2 s
  fake_inbox.py zalo-cli <tmp> send g42 -     takes the text on stdin
  fake_inbox.py slack-cli <tmp> --json watch  one message in dsAI's #dev, a second after Zalo's
  fake_inbox.py slack-cli <tmp> -w dsAI --json read C42 -n N
  fake_inbox.py slack-cli <tmp> -w dsAI send C42 -   takes the text on stdin; one with FAIL in it
                                          fails as Slack's not_in_channel would
  fake_inbox.py slack-out <tmp> ...       a slack-cli that is not signed in: says so and exits
  fake_inbox.py telegram-cli <tmp> --json watch   one message in the group Nhóm Dev
  fake_inbox.py telegram-cli <tmp> --json read -n N -- -1001234
  fake_inbox.py telegram-cli <tmp> send -- -1001234 -   takes the text on stdin
  fake_inbox.py telegram-out <tmp> ...    a telegram-cli with no app set up: says so and exits

Each run of zalo-cli, slack-cli and telegram-cli is written to <tmp>/inbox-calls, each text sent
to <tmp>/sent (JSON lines). Nothing is read from or sent to a real Zalo, Slack or Telegram. `<tmp>` also puts
the test's directory in the command line, so a stand-in left running shows up as left behind.
The bus roles need PyGObject (python3-gi).
"""

import json
import os
import signal
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

role, tmp, args = sys.argv[1], Path(sys.argv[2]), sys.argv[3:]
NAME = IFACE = "org.freedesktop.Notifications"
PATH = "/org/freedesktop/Notifications"


def say(obj):
    print(json.dumps(obj, ensure_ascii=False), flush=True)


def log_call():
    env = " ".join(f"{k}={os.environ.get(k)}" for k in ("ZALO_AUTOSTART", "ZALO_CHATHUB")
                   if role == "zalo-cli")
    with open(tmp / "inbox-calls", "a") as f:
        f.write(f"{role} {' '.join(args)} {env}".rstrip() + "\n")


def sent(service, chat):
    """What was sent to the chat so far, as (time, text)."""
    p = tmp / "sent"
    rows = [json.loads(l) for l in p.read_text().splitlines()] if p.exists() else []
    return [(r["time"], r["text"]) for r in rows if r["service"] == service and r["chat"] == chat]


def keep(service, chat, text):
    """A send that went: kept in <tmp>/sent, so the next read has it."""
    now = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
    with open(tmp / "sent", "a") as f:
        f.write(json.dumps({"service": service, "chat": chat, "text": text, "time": now},
                           ensure_ascii=False) + "\n")


ZALO_CHAT = {"id": "g42", "name": "Gia đình"}
ZALO_NEW = [
    {"id": "7001", "cliMsgId": "c-7001", "from": "u9", "fromName": "Hà",
     "time": "2026-12-07T03:04:05.000Z", "type": "text", "text": "Tối nay về ăn cơm nhé"},
    {"id": "7002", "from": "me", "time": "2026-12-07T03:05:00.000Z", "type": "text", "text": "Dạ"},
]
SLACK_CHAT = {"id": "C42", "name": "#dev"}
SLACK_NEW = {"ts": "1796613000.000100", "time": "2026-12-07T03:10:00.000Z", "from": "U9",
             "fromName": "Bình", "text": "deploy xong chưa anh?"}

if role == "zalo-cli":
    log_call()
    if args == ["watch", "--json"]:
        time.sleep(4)
        for m in ZALO_NEW:
            say({**m, "conversation": ZALO_CHAT})
        time.sleep(600)
        sys.exit(0)
    if args[:2] == ["read", "g42"] and args[-1] == "--json":
        # Slow, as over a slow network: the test picks another chat before the answer.
        time.sleep(2)
        older = [{"id": "6990", "from": "u9", "fromName": "Hà", "time": "2026-12-07T01:00:00.000Z",
                  "type": "text", "text": "Con nhớ mua rau nhé"},
                 {"id": "6991", "from": "me", "time": "2026-12-07T01:02:00.000Z", "type": "photo",
                  "fileName": "rau.jpg", "text": "rau.jpg"}]
        mine = [{"id": f"s{i}", "from": "me", "time": t, "type": "text", "text": x}
                for i, (t, x) in enumerate(sent("zalo", "g42"))]
        say({"conversation": {**ZALO_CHAT, "isGroup": True}, "messages": older + ZALO_NEW + mine,
             "hasMore": True})
        sys.exit(0)
    if args == ["send", "g42", "-"]:
        keep("zalo", "g42", sys.stdin.read())
        print("sent to Gia đình")
        sys.exit(0)
    sys.exit(f"zalo-cli stand-in: unexpected {args}")

if role == "slack-out":
    log_call()
    sys.exit("not signed in to Slack on this computer: sign in in the Slack app (slack-cli login)")

if role == "slack-cli":
    log_call()
    if args == ["--json", "watch"]:
        time.sleep(5)
        say({**SLACK_NEW, "workspace": "dsAI", "chat": SLACK_CHAT})
        time.sleep(600)
        sys.exit(0)
    if args[:5] == ["-w", "dsAI", "--json", "read", "C42"]:
        older = {"ts": "1796612000.000100", "time": "2026-12-07T02:53:20.000Z", "from": "me",
                 "fromName": "me", "text": "Anh deploy lúc 10h nhé", "replies": 1}
        mine = [{"ts": f"1796613100.00{i:04d}", "time": t, "from": "me", "fromName": "me", "text": x}
                for i, (t, x) in enumerate(sent("slack", "C42"))]
        say({"workspace": "dsAI", "chat": {**SLACK_CHAT, "kind": "channel"}, "thread": None,
             "messages": [older, SLACK_NEW] + mine, "hasMore": False})
        sys.exit(0)
    if args == ["-w", "dsAI", "send", "C42", "-"]:
        text = sys.stdin.read()
        if "FAIL" in text:
            print("sending to #dev", flush=True)
            sys.exit("error: not_in_channel")
        keep("slack", "C42", text)
        print(f"sent to #dev in dsAI ({len(text)} characters)")
        sys.exit(0)
    sys.exit(f"slack-cli stand-in: unexpected {args}")

TG_CHAT = {"id": "-1001234", "name": "Nhóm Dev", "kind": "group"}
TG_NEW = {"id": "3145728", "time": "2026-12-07T02:00:00.000Z", "from": "77", "fromName": "Bình",
          "text": "tối nay họp lúc mấy giờ?"}

if role == "telegram-out":
    log_call()
    sys.exit("error: no Telegram app set up: create one at https://my.telegram.org, then "
             "telegram-cli setup --api-id <id> --api-hash -")

if role == "telegram-cli":
    log_call()
    if args == ["--json", "watch"]:
        time.sleep(3)  # before Zalo's and Slack's: listed after them
        say({**TG_NEW, "chat": TG_CHAT})
        time.sleep(600)
        sys.exit(0)
    if args[:3] == ["--json", "read", "-n"] and args[4:] == ["--", "-1001234"]:
        older = {"id": "2097152", "time": "2026-12-07T01:30:00.000Z", "from": "me",
                 "fromName": "Lê", "text": "mai họp nhé, em gửi [file: agenda.pdf]"}
        mine = [{"id": f"40{i:05d}", "time": t, "from": "me", "fromName": "Lê", "text": x}
                for i, (t, x) in enumerate(sent("telegram", "-1001234"))]
        say({"chat": TG_CHAT, "messages": [older, TG_NEW] + mine, "hasMore": True})
        sys.exit(0)
    if args == ["send", "--", "-1001234", "-"]:
        text = sys.stdin.read()
        keep("telegram", "-1001234", text)
        print("sent to Nhóm Dev (4000000)")
        sys.exit(0)
    sys.exit(f"telegram-cli stand-in: unexpected {args}")

import gi  # noqa: E402

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

if role == "notifyd":
    XML = f"""<node><interface name="{IFACE}">
      <method name="Notify">
        <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
        <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
        <arg type="a{{sv}}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/>
      </method>
    </interface></node>"""
    ids = 0

    def call(_conn, _sender, _path, _iface, method, params, inv):
        global ids
        app, _replaces, _icon, summary, body, *_ = params.unpack()
        ids += 1
        with open(tmp / "desktop-notifications", "a") as f:
            f.write(json.dumps([app, summary, body], ensure_ascii=False) + "\n")
        inv.return_value(GLib.Variant("(u)", (ids,)))

    conn = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    conn.register_object(PATH, Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], call, None, None)
    Gio.bus_own_name_on_connection(conn, NAME, Gio.BusNameOwnerFlags.NONE,
                                   lambda *_: (tmp / "notifyd-ready").write_text("ready\n"), None)
    loop = GLib.MainLoop()
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, lambda: loop.quit() or GLib.SOURCE_REMOVE)
    loop.run()
elif role == "app":
    print("Telegram stand-in: notifications through Chathub's bus", flush=True)
    inside = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    outside = Gio.DBusConnection.new_for_address_sync(
        args[0], Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None, None)

    def notify(conn, app, summary, body):
        conn.call_sync(NAME, PATH, IFACE, "Notify",
                       GLib.Variant("(susssasa{sv}i)", (app, 0, "", summary, body, [], {}, -1)),
                       GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, 5000, None)
        print(f"notified {app}: {summary}", flush=True)

    # zalo-cli must be up first (3 s after it starts) for the Zalo notification to be left out.
    time.sleep(6)
    notify(inside, "Telegram Desktop", "Nhóm Dev", "<b>Bình</b>: deploy xong &amp; chạy rồi")
    notify(inside, "Slack", "#dev", "Slack inside Chathub")
    notify(inside, "Zalo", "Hà", "a Zalo notification zalo-cli already has")
    notify(inside, "Chromium", "web", "the browser is on Chathub's bus too")
    notify(inside, "Chathub", "Lan", "one of Chathub's own notices")
    # A Slack started from the desktop: on the desktop's bus, never through Chathub's.
    notify(outside, "Slack", "#general", "from a Slack outside Chathub")
    time.sleep(600)
else:
    sys.exit(f"unknown role {role}")
