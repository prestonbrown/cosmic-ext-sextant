#!/usr/bin/env python3
"""Holds the seat's input method, as a dictation or keyboard app does, until it is stopped.

    hold-input-method.py SOCKET

SOCKET is the full path of the test desktop's Wayland socket. The environment is never read, so
this cannot take the input method of the desktop it is started from by accident.

Each line on standard input is written into whatever has text input, as dictation does.

A compositor sends text input "enter" only while there is one. Used by nested-check.sh.
"""
import argparse
import os
import select
import socket
import struct
import sys


def message(obj, opcode, payload=b""):
    return struct.pack("=II", obj, ((8 + len(payload)) << 16) | opcode) + payload


def string(text):
    data = text.encode() + b"\0"
    return struct.pack("=I", len(data)) + data + b"\0" * (-len(data) % 4)


parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("socket", metavar="SOCKET")
path = parser.parse_args().socket
if not os.path.isabs(path):
    parser.error("SOCKET must be a full path")
wire = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
wire.connect(path)
REGISTRY, SYNCED, SEAT, MANAGER, INPUT_METHOD = 2, 3, 4, 5, 6
# wl_display.get_registry, then wl_display.sync to know the list is complete.
wire.sendall(message(1, 1, struct.pack("=I", REGISTRY)) + message(1, 0, struct.pack("=I", SYNCED)))
globals_, buffered, bound = {}, b"", False
typed, done_events = b"", 0
sources = [wire, sys.stdin.fileno()]
while True:
    ready = select.select(sources, [], [])[0]
    if sys.stdin.fileno() in ready:
        data = os.read(sys.stdin.fileno(), 4096)
        if not data:
            sources.remove(sys.stdin.fileno())
        *lines, typed = (typed + data).split(b"\n")
        for line in lines:
            # zwp_input_method_v2.commit_string, then commit with the count of "done" events.
            wire.sendall(message(INPUT_METHOD, 0, string(line.decode()))
                         + message(INPUT_METHOD, 3, struct.pack("=I", done_events)))
    if wire not in ready:
        continue
    data = wire.recv(65536)
    if not data:
        break
    buffered += data
    while len(buffered) >= 8:
        obj, word = struct.unpack("=II", buffered[:8])
        size, opcode = word >> 16, word & 0xFFFF
        if len(buffered) < size:
            break
        body, buffered = buffered[8:size], buffered[size:]
        if obj == 1 and opcode == 0:
            raise SystemExit(f"hold-input-method: protocol error {body!r}")
        if obj == INPUT_METHOD and opcode == 5:
            done_events += 1
        if obj == REGISTRY and opcode == 0:
            name, length = struct.unpack("=II", body[:8])
            globals_[body[8:8 + length - 1].decode()] = name
        elif obj == SYNCED and not bound:
            bound = True
            for interface, ident in (("wl_seat", SEAT), ("zwp_input_method_manager_v2", MANAGER)):
                wire.sendall(message(REGISTRY, 0, struct.pack("=I", globals_[interface])
                                     + string(interface) + struct.pack("=II", 1, ident)))
            # zwp_input_method_manager_v2.get_input_method(seat, id)
            wire.sendall(message(MANAGER, 0, struct.pack("=II", SEAT, INPUT_METHOD)))
            print("holding the input method", flush=True)
