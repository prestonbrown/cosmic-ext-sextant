#!/usr/bin/env python3
"""Types on a virtual US keyboard, for tools/screenshots.sh.

    shot-keys.py SOCKET STEP...

SOCKET is the full path of the test desktop's Wayland socket; the environment is never read, so
this cannot type into the desktop it is started from by accident. A STEP is one of:

    text:hello      types it, 60 ms from key to key (pace:MS changes that)
    ctrl+4, Down    presses a key, with ctrl, shift or super held (ctrl+shift+o)
    wait:500        waits so many milliseconds

A nested compositor reads key numbers, so these are the numbers of a real keyboard.
"""
import os
import socket
import struct
import sys
import time

ROWS = {2: "1234567890-=", 16: "qwertyuiop[]", 30: "asdfghjkl;'`", 43: "\\zxcvbnm,./", 57: " "}
CODES = {char: first + i for first, row in ROWS.items() for i, char in enumerate(row)}
SHIFTED = dict(zip('!@#$%^&*()_+{}:"~|<>?', "1234567890-=[];'`\\,./"))
NAMES = {"Escape": 1, "BackSpace": 14, "Return": 28, "Up": 103, "Down": 108}
HELD = {"ctrl": (29, 4), "shift": (42, 1), "super": (125, 64)}  # key number, modifier bit
KEYMAP = b"""xkb_keymap {
  xkb_keycodes { include "evdev+aliases(qwerty)" };
  xkb_types { include "complete" };
  xkb_compat { include "complete" };
  xkb_symbols { include "pc+us+inet(evdev)" };
};\0"""
REGISTRY, SYNCED, SEAT, MANAGER, KEYBOARD = 2, 3, 4, 5, 6


def message(obj, opcode, payload=b""):
    return struct.pack("=II", obj, ((8 + len(payload)) << 16) | opcode) + payload


def string(text):
    data = text.encode() + b"\0"
    return struct.pack("=I", len(data)) + data + b"\0" * (-len(data) % 4)


class Keyboard:
    def __init__(self, path):
        self.wire = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.wire.connect(path)
        self.wire.sendall(message(1, 1, struct.pack("=I", REGISTRY)))
        names = self.sync({})
        for interface, ident in (("wl_seat", SEAT), ("zwp_virtual_keyboard_manager_v1", MANAGER)):
            self.wire.sendall(message(REGISTRY, 0, struct.pack("=I", names[interface]) + string(interface)
                                      + struct.pack("=II", 1, ident)))
        self.wire.sendall(message(MANAGER, 0, struct.pack("=II", SEAT, KEYBOARD)))
        fd = os.memfd_create("keymap")
        os.write(fd, KEYMAP)
        socket.send_fds(self.wire, [message(KEYBOARD, 0, struct.pack("=II", 1, len(KEYMAP)))], [fd])
        self.sync({})

    def sync(self, names):
        """Waits until the compositor has read everything; collects the globals it lists."""
        self.wire.sendall(message(1, 0, struct.pack("=I", SYNCED)))
        buffered = b""
        while True:
            buffered += self.wire.recv(65536) or sys.exit("shot-keys: the desktop is gone")
            while len(buffered) >= 8:
                obj, word = struct.unpack("=II", buffered[:8])
                size, opcode = word >> 16, word & 0xFFFF
                if len(buffered) < size:
                    break
                body, buffered = buffered[8:size], buffered[size:]
                if obj == 1 and opcode == 0:
                    sys.exit(f"shot-keys: protocol error {body!r}")
                if obj == REGISTRY and opcode == 0:
                    name, length = struct.unpack("=II", body[:8])
                    names[body[8:8 + length - 1].decode()] = name
                if obj == SYNCED:
                    return names

    def send(self, code, down):
        now = int(time.monotonic() * 1000) & 0xFFFFFFFF
        self.wire.sendall(message(KEYBOARD, 1, struct.pack("=III", now, code, down)))

    def hold(self, names):
        """Tells the desktop which of HELD are down now."""
        bits = sum(HELD[name][1] for name in names)
        self.wire.sendall(message(KEYBOARD, 2, struct.pack("=IIII", bits, 0, 0, 0)))

    def press(self, code, held=()):
        for name in held:
            self.send(HELD[name][0], 1)
        if held:
            self.hold(held)
            time.sleep(0.02)
        self.send(code, 1)
        time.sleep(0.015)
        self.send(code, 0)
        if held:
            time.sleep(0.02)
            for name in held:
                self.send(HELD[name][0], 0)
            self.hold(())


def main():
    if "--help" in sys.argv:
        print(__doc__)
        return
    if len(sys.argv) < 3 or not sys.argv[1].startswith("/"):
        sys.exit(__doc__)
    keyboard, pace = Keyboard(sys.argv[1]), 0.06
    time.sleep(0.1)
    for step in sys.argv[2:]:
        kind, _, value = step.partition(":")
        if kind == "wait":
            time.sleep(int(value) / 1000)
        elif kind == "pace":
            pace = int(value) / 1000
        elif kind == "text":
            for char in value:
                plain = SHIFTED.get(char, char.lower())
                keyboard.press(CODES[plain], ["shift"] if plain != char else ())
                time.sleep(max(0, pace - 0.015))
        else:
            *held, key = step.split("+")
            keyboard.press(NAMES.get(key) or CODES[key], held)
            time.sleep(0.1)
    keyboard.sync({})
    time.sleep(0.1)


main()
