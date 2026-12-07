#!/usr/bin/env python3
"""A stand-in desktop app that reads the color scheme the way Telegram, Slack and Zalo do: from
the portal's Settings on its session bus (Chathub's proxy), at start and on each SettingChanged.

  fake_bus_app.py OUT     appends "start S all S" and "changed S read S all S" lines to OUT

Needs PyGObject (python3-gi).
"""

import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

NAME = "org.freedesktop.portal.Desktop"
PATH = "/org/freedesktop/portal/desktop"
IFACE = "org.freedesktop.portal.Settings"
NS = "org.freedesktop.appearance"
KEY = "color-scheme"
out = sys.argv[1]
conn = Gio.bus_get_sync(Gio.BusType.SESSION, None)


def portal(method, args, reply):
    return conn.call_sync(NAME, PATH, IFACE, method, args, GLib.VariantType(reply),
                          Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]


def read():
    one = portal("ReadOne", GLib.Variant("(ss)", (NS, KEY)), "(v)")
    every = portal("ReadAll", GLib.Variant("(as)", ([NS],)), "(a{sa{sv}})")
    return f"read {one} all {every.get(NS, {}).get(KEY)}"


def note(line):
    print(line, flush=True)
    with open(out, "a") as f:
        f.write(line + "\n")


def changed(_conn, _sender, _path, _iface, _signal, params):
    ns, key, value = params.unpack()
    if (ns, key) == (NS, KEY):
        note(f"changed {value} {read()}")


# By the portal's well-known name, as real apps subscribe: GDBus then takes only signals from
# its owner, so Chathub's own announcements must come from the portal's unique name.
conn.signal_subscribe(NAME, IFACE, "SettingChanged", PATH, NS, Gio.DBusSignalFlags.NONE, changed)
note("start " + read().removeprefix("read "))
GLib.MainLoop().run()
