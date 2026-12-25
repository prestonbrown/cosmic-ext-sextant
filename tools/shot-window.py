#!/usr/bin/env python3
"""A made-up window, minimized, for tools/screenshots.sh: shot-window.py APP_ID TITLE [MB].

MB is memory it holds on to, so that "quit" has something to show.
"""
import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk  # noqa: E402

app_id, title = sys.argv[1:3]
ballast = bytearray(b"x") * (int(sys.argv[3]) << 20 if len(sys.argv) > 3 else 0)
app = Gtk.Application(application_id=app_id)


def show(_):
    window = Gtk.ApplicationWindow(application=app, title=title)
    window.present()
    GLib.timeout_add(700, window.minimize)


app.connect("activate", show)
app.run([])
