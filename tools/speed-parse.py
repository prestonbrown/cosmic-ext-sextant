#!/usr/bin/env python3
"""Read a Sextant service log taken with WAYLAND_DEBUG=1 and print show and key latencies.

  show: from the client's send time (logged by the service as "show, sent at <µs>")
        to the first buffer attached to the surface created after it. Other
        surfaces of the service (its 1×1 anchor) do not count.
  key:  from each key press the service receives to the first attach after the
        service applied the new text ("query applied", SEXTANT_TRACE=1). An attach
        in between (a cursor blink) does not count, and a press repeated on
        another wl_keyboard object (same serial) counts once.

Trace lines carry UTC wall-clock times ("[hh:mm:ss.µs]"); the service's own lines
carry CLOCK_REALTIME microseconds. Both are put on one epoch-µs clock.

Usage: speed-parse.py LOG [--show-budget MS] [--key-budget MS]
Exits 1 when a p95 is over its budget, 2 when the log holds no measurements.
"""
import argparse
import math
import re
import sys

# Two threads can write at once, which leaves a stray "[" before the time.
TRACE = re.compile(r"^\[+(\d\d):(\d\d):(\d\d)\.(\d{6})\]\s+(.*)$")
SERVICE = re.compile(r"^\[(\d{13,})\]\s+(.*)$")
ATTACH = re.compile(r"-> wl_surface#(\d+)\.attach\(wl_buffer#")
CREATE = re.compile(r"-> wl_compositor#\d+\.create_surface\(new id wl_surface#(\d+)\)")
KEY_PRESS = re.compile(r"wl_keyboard#\d+\.key\((\d+), \d+, \d+, 1\)")
# A press with no applied query this long after it changed nothing (a
# modifier) and is dropped. The gate types only keys that change the text, and
# it checks the measured count, so a real press dropped here fails the gate.
STALE_PRESS_US = 1_000_000
SHOW = re.compile(r"show, sent at (\d+)")
APPLIED = re.compile(r"query applied")
SEARCH_US = re.compile(r"query applied, \d+ chars, search (\d+) µs")


def search_times(lines):
    """The UI thread's search time per applied keystroke, in ms."""
    return [int(m.group(1)) / 1000 for line in lines if (m := SEARCH_US.search(line))]
DAY_US = 86_400_000_000


def events(lines):
    """Yields (epoch_us, kind, value) in log order."""
    last = None  # the latest epoch µs seen, from either kind of line
    for line in lines:
        # The service and libwayland share stderr, so a trace line can split a
        # service line and strip its timestamp. "Applied" needs no time of its own.
        if not SERVICE.match(line):
            if APPLIED.search(line):
                if last is not None:
                    yield last, "applied", None
                continue
            s = SHOW.search(line)
            if s:
                # The client's send time is in the text itself.
                yield last, "show", int(s.group(1))
                continue
        m = SERVICE.match(line)
        if m:
            t = int(m.group(1))
            last = t
            s = SHOW.search(m.group(2))
            if s:
                yield t, "show", int(s.group(1))
            elif APPLIED.search(m.group(2)):
                yield t, "applied", None
            continue
        m = TRACE.match(line)
        if not m or last is None:
            continue
        h, mi, s, us = (int(g) for g in m.groups()[:4])
        # A trace line carries only the time of day: take the day that puts it
        # nearest the latest known time, which handles UTC midnight either way.
        t = last - last % DAY_US + ((h * 60 + mi) * 60 + s) * 1_000_000 + us
        if t < last - DAY_US // 2:
            t += DAY_US
        elif t > last + DAY_US // 2:
            t -= DAY_US
        last = t
        body = m.group(5)
        a = ATTACH.search(body)
        if a:
            yield t, "attach", int(a.group(1))
            continue
        c = CREATE.search(body)
        if c:
            yield t, "create", int(c.group(1))
            continue
        else:
            k = KEY_PRESS.search(body)
            if k:
                yield t, "key", int(k.group(1))


def latencies(lines):
    shows, keys = [], []
    waiting_show = None
    # Presses not yet drawn, oldest first: [press time, applied?]. Two presses
    # can arrive before one redraw when the UI thread is slow.
    pending = []
    seen_serials = set()
    launcher = None  # the surface created for the latest show
    expect_surface = False
    for t, kind, value in events(lines):
        if kind == "create":
            if expect_surface:
                launcher = value
                expect_surface = False
            continue
        if kind == "attach" and value != launcher:
            continue
        if kind == "show":
            if waiting_show is not None:
                # The previous show never drew: as slow as it gets.
                shows.append(math.inf)
            expect_surface = True
            # A client that sent no time ("show 0") is not measured.
            waiting_show = value or None
        elif kind == "key":
            # Every wl_keyboard the client holds gets the same press with the
            # same serial, interleaved with other presses under load: count it once.
            if value in seen_serials:
                continue
            seen_serials.add(value)
            pending.append([t, False])
        elif kind == "applied":
            # Each applied query answers the oldest press not yet applied.
            pending = [p for p in pending if p[1] or t - p[0] < STALE_PRESS_US]
            for p in pending:
                if not p[1]:
                    p[1] = True
                    break
        elif kind == "attach":
            if waiting_show is not None:
                shows.append((t - waiting_show) / 1000)
                waiting_show = None
            keys.extend((t - p[0]) / 1000 for p in pending if p[1])
            pending = [p for p in pending if not p[1]]
    if waiting_show is not None:
        shows.append(math.inf)
    return shows, keys


def p95(xs):
    s = sorted(xs)
    return s[min(len(s) - 1, round(0.95 * (len(s) - 1)))]


def summary(name, xs):
    s = sorted(xs)
    return (f"{name}: n={len(s)} min {s[0]:.2f} median {s[len(s) // 2]:.2f} "
            f"p95 {p95(s):.2f} max {s[-1]:.2f} ms")


# A single sample this many times over budget fails the gate even when p95
# passes: a stall the user feels is not averaged away.
CEILING = 4


def verdict(shows, keys, searches, show_budget, key_budget, search_budget):
    """The reasons the run fails; empty when it passes."""
    out = []
    undrawn = sum(1 for x in shows if math.isinf(x))
    if undrawn:
        out.append(f"{undrawn} show(s) never drew")
    if p95(shows) > show_budget:
        out.append(f"show p95 over {show_budget} ms")
    elif max(drawn := [x for x in shows if not math.isinf(x)] or [0]) > CEILING * show_budget:
        out.append(f"a show took {max(drawn):.1f} ms, over {CEILING}x the budget")
    if p95(keys) > key_budget:
        out.append(f"key p95 over {key_budget} ms")
    elif max(keys) > CEILING * key_budget:
        out.append(f"a key took {max(keys):.1f} ms, over {CEILING}x the budget")
    if searches and max(searches) > search_budget:
        out.append(f"a keystroke's search took {max(searches):.1f} ms, over {search_budget} ms")
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("log")
    ap.add_argument("--show-budget", type=float, default=50.0)
    ap.add_argument("--key-budget", type=float, default=25.0)
    ap.add_argument("--search-budget", type=float, default=5.0, help="max ms of search for any keystroke")
    ap.add_argument("--verbose", action="store_true", help="print every latency in order")
    ap.add_argument("--expect-shows", type=int, default=1, help="fail on fewer measured shows")
    ap.add_argument("--expect-keys", type=int, default=1, help="fail on fewer measured keys")
    a = ap.parse_args()
    with open(a.log, errors="replace") as f:
        lines = f.readlines()
    shows, keys = latencies(lines)
    searches = search_times(lines)
    if len(shows) < a.expect_shows or len(keys) < a.expect_keys:
        print(
            f"FAIL measured {len(shows)} of {a.expect_shows} shows, {len(keys)} of {a.expect_keys} keys",
            file=sys.stderr,
        )
        return 2
    if a.verbose:
        print("shows:", " ".join(f"{x:.1f}" for x in shows))
        print("keys: ", " ".join(f"{x:.1f}" for x in keys))
    print(summary("show", shows))
    print(summary("key ", keys))
    reasons = verdict(shows, keys, searches, a.show_budget, a.key_budget, a.search_budget)
    for r in reasons:
        print(f"FAIL {r}")
    return 1 if reasons else 0


if __name__ == "__main__":
    sys.exit(main())
