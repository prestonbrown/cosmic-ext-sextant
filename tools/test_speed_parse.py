#!/usr/bin/env python3
"""Tests for speed-parse.py on hand-written logs. Run: python3 -I tools/test_speed_parse.py"""
import importlib.util
import pathlib
import math
import unittest

spec = importlib.util.spec_from_file_location(
    "speed_parse", pathlib.Path(__file__).with_name("speed-parse.py"))
sp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sp)

# 2026-12-18 04:00:00 UTC in epoch µs.
BASE = 1797566400_000000


def svc(us_after_base, text):
    return f"[{BASE + us_after_base}] {text}"


class Latencies(unittest.TestCase):
    def test_show_runs_from_client_send_to_first_attach(self):
        log = [
            svc(0, "show, sent at %d" % (BASE - 1000)),           # sent 1 ms before the log line
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:00.004000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
            "[04:00:00.020000]  -> wl_surface#47.attach(wl_buffer#55, 0, 0)",
        ]
        shows, keys = sp.latencies(log)
        self.assertEqual(shows, [5.0])
        self.assertEqual(keys, [])

    def test_a_show_without_a_send_time_is_not_measured(self):
        log = [
            svc(0, "show, sent at 0"),
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:00.004000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[0], [])

    def test_key_ignores_an_attach_before_the_text_was_applied(self):
        log = [
            svc(0, "show, sent at 0"),
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:01.000000] wl_keyboard#20.key(31, 1000, 30, 1)",
            "[04:00:01.002000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",  # cursor blink
            svc(1_003000, "query applied, 1 chars"),
            "[04:00:01.009000]  -> wl_surface#47.attach(wl_buffer#55, 0, 0)",
        ]
        _, keys = sp.latencies(log)
        self.assertEqual(keys, [9.0])

    def test_a_key_release_is_not_a_press(self):
        log = [
            svc(0, "show, sent at 0"),
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:01.000000] wl_keyboard#20.key(31, 1000, 30, 0)",
            svc(1_001000, "query applied, 1 chars"),
            "[04:00:01.004000]  -> wl_surface#47.attach(wl_buffer#55, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[1], [])

    def test_one_press_seen_by_several_keyboards_counts_once(self):
        log = [
            svc(0, "show, sent at 0"),
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:01.000000] wl_keyboard#21.key(40, 1000, 30, 1)",
            "[04:00:01.000500] wl_keyboard#45.key(40, 1000, 30, 1)",
            svc(1_001000, "query applied, 1 chars"),
            "[04:00:01.003000]  -> wl_surface#47.attach(wl_buffer#55, 0, 0)",
            "[04:00:01.010000] wl_keyboard#64.key(40, 1000, 30, 1)",   # late copy of the same press
            "[04:00:01.090000] wl_keyboard#21.key(42, 1080, 31, 1)",
            svc(1_091000, "query applied, 2 chars"),
            "[04:00:01.094000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[1], [3.0, 4.0])

    def test_a_press_that_changes_no_text_is_not_charged_to_the_next(self):
        log = [
            svc(0, "show, sent at 0"),
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:01.000000] wl_keyboard#21.key(50, 1000, 42, 1)",   # Shift: no text change
            "[04:00:01.002000]  -> wl_surface#47.attach(wl_buffer#55, 0, 0)",
            "[04:00:02.080000] wl_keyboard#21.key(52, 2080, 30, 1)",
            svc(2_081000, "query applied, 1 chars"),
            "[04:00:02.085000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[1], [5.0])

    def test_trace_crossing_utc_midnight(self):
        before_midnight = BASE - 4 * 3600 * 1_000_000 - 2000   # 23:59:59.998 the day before
        log = [
            f"[{before_midnight}] show, sent at {before_midnight}",
            "[23:59:59.999000]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[00:00:00.003000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[0], [5.0])

    def test_another_surface_drawing_first_is_not_the_launcher(self):
        log = [
            svc(0, "show, sent at %d" % BASE),
            "[04:00:00.000300]  -> wl_surface#45.attach(wl_buffer#40, 0, 0)",   # the anchor redraws
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#71)",
            "[04:00:00.006000]  -> wl_surface#71.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[0], [6.0])

    def test_a_show_that_never_draws_counts_as_infinitely_slow(self):
        log = [
            svc(0, "show, sent at %d" % BASE),
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#71)",
            svc(400_000, "show, sent at %d" % (BASE + 400_000)),
            "[04:00:00.400500]  -> wl_compositor#31.create_surface(new id wl_surface#72)",
            "[04:00:00.406000]  -> wl_surface#72.attach(wl_buffer#57, 0, 0)",
            svc(900_000, "show, sent at %d" % (BASE + 900_000)),
        ]
        shows, _ = sp.latencies(log)
        self.assertEqual(shows, [math.inf, 6.0, math.inf])

    def test_an_applied_line_split_by_a_trace_line_still_counts(self):
        log = [
            svc(0, "show, sent at 0"),
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:00.010000] wl_keyboard#21.key(30, 0, 30, 1)",
            "[1797566400012",
            "[04:00:00.012500]  -> wl_surface#47.damage_buffer(0, 0, 10, 10)",
            "000] query applied, 1 chars, search 100 µs",
            "[04:00:00.014000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[1], [4.0])

    def test_search_times_are_read_from_applied_lines(self):
        log = [svc(0, "query applied, 3 chars, search 120 µs"), "000] query applied, 5 chars, search 20131 µs"]
        self.assertEqual(sp.search_times(log), [0.12, 20.131])

    def test_two_presses_before_one_redraw_are_both_measured(self):
        log = [
            svc(0, "show, sent at 0"),
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:00.010000] wl_keyboard#21.key(30, 0, 30, 1)",
            "[04:00:00.012000] wl_keyboard#21.key(31, 0, 31, 1)",
            svc(15_000, "query applied, 1 chars, search 100 µs"),
            svc(16_000, "query applied, 2 chars, search 100 µs"),
            "[04:00:00.020000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[1], [10.0, 8.0])

    def test_interleaved_copies_of_two_presses_count_twice_not_four_times(self):
        log = [
            svc(0, "show, sent at 0"),
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:00.010000] wl_keyboard#21.key(40, 0, 1, 1)",
            "[04:00:00.012000] wl_keyboard#21.key(42, 0, 1, 1)",
            "[04:00:00.012100] wl_keyboard#61.key(40, 0, 1, 1)",
            "[04:00:00.012200] wl_keyboard#61.key(42, 0, 1, 1)",
            svc(15_000, "query applied, 1 chars, search 100 µs"),
            svc(16_000, "query applied, 2 chars, search 100 µs"),
            "[04:00:00.020000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[1], [10.0, 8.0])

    def test_a_show_line_split_by_a_trace_line_still_counts(self):
        log = [
            svc(0, "service ready"),
            "[17975664000",
            "[04:00:00.000100]  -> wl_display#1.sync(new id wl_callback#3)",
            "00000] show, sent at %d" % BASE,
            "[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:00.007000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[0], [7.0])

    def test_a_trace_line_with_a_stray_bracket_still_counts(self):
        log = [
            svc(0, "show, sent at %d" % (BASE - 1000)),
            "[[04:00:00.000500]  -> wl_compositor#31.create_surface(new id wl_surface#47)",
            "[04:00:00.004000]  -> wl_surface#47.attach(wl_buffer#57, 0, 0)",
        ]
        self.assertEqual(sp.latencies(log)[0], [5.0])

    def test_p95_picks_the_high_tail(self):
        self.assertEqual(sp.p95([float(x) for x in range(1, 21)]), 19.0)


class Verdict(unittest.TestCase):
    def check(self, shows, keys, searches=()):
        return sp.verdict(shows, keys, list(searches), 50, 25, 5)

    def test_fast_runs_pass(self):
        self.assertEqual(self.check([5.0] * 21, [8.0] * 52, [0.5]), [])

    def test_one_show_that_never_draws_fails_though_p95_is_fine(self):
        self.assertEqual(len(self.check([5.0] * 20 + [math.inf], [8.0] * 52)), 1)

    def test_two_keys_taking_seconds_fail_though_p95_is_fine(self):
        self.assertEqual(len(self.check([5.0] * 21, [8.0] * 50 + [5000.0] * 2)), 1)

    def test_a_key_just_under_the_ceiling_passes(self):
        self.assertEqual(self.check([5.0] * 21, [8.0] * 51 + [99.0]), [])

    def test_slow_search_fails(self):
        self.assertEqual(len(self.check([5.0] * 21, [8.0] * 52, [6.0])), 1)


if __name__ == "__main__":
    unittest.main()
