#!/usr/bin/env python3
"""Holds the seat's input method, as a dictation or keyboard app does, until it is stopped.

A compositor sends text input "enter" only while there is one. Used by nested-check.sh.
"""
import os
import socket
import struct


def message(obj, opcode, payload=b""):
    return struct.pack("=II", obj, ((8 + len(payload)) << 16) | opcode) + payload


def string(text):
    data = text.encode() + b"\0"
    return struct.pack("=I", len(data)) + data + b"\0" * (-len(data) % 4)


path = os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"])
wire = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
wire.connect(path)
REGISTRY, SYNCED, SEAT, MANAGER, INPUT_METHOD = 2, 3, 4, 5, 6
# wl_display.get_registry, then wl_display.sync to know the list is complete.
wire.sendall(message(1, 1, struct.pack("=I", REGISTRY)) + message(1, 0, struct.pack("=I", SYNCED)))
globals_, buffered, bound = {}, b"", False
while True:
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
