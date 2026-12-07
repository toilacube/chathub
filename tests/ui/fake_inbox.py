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

Each run of zalo-cli is written to <tmp>/inbox-calls. `<tmp>` also puts the test's directory in
the command line, so a stand-in left running shows up as left behind. The bus roles need
PyGObject (python3-gi).
"""

import json
import os
import signal
import sys
import time
from pathlib import Path

role, tmp, args = sys.argv[1], Path(sys.argv[2]), sys.argv[3:]
NAME = IFACE = "org.freedesktop.Notifications"
PATH = "/org/freedesktop/Notifications"


def say(obj):
    print(json.dumps(obj, ensure_ascii=False), flush=True)


if role == "zalo-cli":
    with open(tmp / "inbox-calls", "a") as f:
        f.write(f"{role} {' '.join(args)} ZALO_AUTOSTART={os.environ.get('ZALO_AUTOSTART')}\n")
    assert args == ["watch", "--json"], args
    time.sleep(4)
    say({"id": "7001", "cliMsgId": "c-7001", "conversation": {"id": "g42", "name": "Gia đình"},
         "from": "u9", "fromName": "Hà", "time": "2026-12-07T03:04:05.000Z", "type": "text",
         "text": "Tối nay về ăn cơm nhé"})
    say({"id": "7002", "conversation": {"id": "g42", "name": "Gia đình"}, "from": "me",
         "time": "2026-12-07T03:05:00.000Z", "type": "text", "text": "Dạ"})
    time.sleep(600)
    sys.exit(0)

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
