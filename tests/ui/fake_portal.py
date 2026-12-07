#!/usr/bin/env python3
"""A stand-in for xdg-desktop-portal's Settings on a private test bus: the desktop's
`org.freedesktop.appearance` `color-scheme`, which the test flips with signals.

  fake_portal.py READY_FILE SCHEME     SIGUSR1: the desktop turns dark, SIGUSR2: light

Writes READY_FILE once it owns org.freedesktop.portal.Desktop. Needs PyGObject (python3-gi).
"""

import signal
import sys
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

NAME = "org.freedesktop.portal.Desktop"
PATH = "/org/freedesktop/portal/desktop"
IFACE = "org.freedesktop.portal.Settings"
NS = "org.freedesktop.appearance"
KEY = "color-scheme"
XML = f"""<node><interface name="{IFACE}">
  <method name="Read"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
  <method name="ReadOne"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
  <method name="ReadAll"><arg type="as" direction="in"/><arg type="a{{sa{{sv}}}}" direction="out"/></method>
  <signal name="SettingChanged"><arg type="s"/><arg type="s"/><arg type="v"/></signal>
  <property name="version" type="u" access="read"/>
</interface></node>"""

ready, scheme = Path(sys.argv[1]), int(sys.argv[2])
conn = None


def call(_conn, _sender, _path, _iface, method, params, inv):
    if method in ("Read", "ReadOne"):
        ns, key = params.unpack()
        if (ns, key) != (NS, KEY):
            return inv.return_dbus_error("org.freedesktop.portal.Error.NotFound", "Requested setting not found")
        value = GLib.Variant("u", scheme)
        if method == "Read":
            value = GLib.Variant("v", value)
        return inv.return_value(GLib.Variant("(v)", (value,)))
    if method == "ReadAll":
        (wanted,) = params.unpack()
        hit = not wanted or any(w == NS or (w.endswith("*") and NS.startswith(w[:-1])) for w in wanted)
        all_ = {NS: {KEY: GLib.Variant("u", scheme)}} if hit else {}
        return inv.return_value(GLib.Variant("(a{sa{sv}})", (all_,)))


def prop(*_):
    return GLib.Variant("u", 2)


def flip(to):
    global scheme
    scheme = to
    conn.emit_signal(None, PATH, IFACE, "SettingChanged", GLib.Variant("(ssv)", (NS, KEY, GLib.Variant("u", to))))
    print(f"[portal] desktop color-scheme {to}", flush=True)
    return GLib.SOURCE_CONTINUE


def acquired(c, _name):
    ready.write_text("ready\n")


conn = Gio.bus_get_sync(Gio.BusType.SESSION, None)
info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]
conn.register_object(PATH, info, call, prop, None)
Gio.bus_own_name_on_connection(conn, NAME, Gio.BusNameOwnerFlags.NONE, acquired, None)
loop = GLib.MainLoop()
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, flip, 1)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR2, flip, 2)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, lambda: loop.quit() or GLib.SOURCE_REMOVE)
loop.run()
