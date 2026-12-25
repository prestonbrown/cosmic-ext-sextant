# Sextant

A keyboard launcher for the COSMIC desktop, in Rust on libcosmic: one resident service
(`cosmic-ext-sextant serve`) that a tiny client (`toggle`, `show`, `hide`, `settings`)
talks to over a Unix socket. Speed is the product: the launcher must be on screen and
answering keys within a few milliseconds.

- `docs/DESIGN.md`: what Sextant does and why.

## Layout

- `src/app.rs`: the libcosmic app: surface lifecycle, selection, keys, scroll.
- `src/view.rs`: widgets. Colors come from `Palette` (the active COSMIC theme).
- `src/layout.rs`: pure, unit-tested sizing and grouping; every size constant lives here.
- `src/engine.rs`, `fuzzy.rs`, `frecency.rs`, `history.rs`: query fan-out and ranking.
- `src/providers/`: one file per result source (apps, windows, files, answers, web, …).
  `src/clipboard/`, `src/accounts/` (Evolution Data Server), `src/ai.rs` and `src/ai/` (Ask AI: a table of
  CLI tools, Ollama, a user-written command), `src/superkey.rs` (taking over COSMIC's Launcher action).
- `crates/sextant-answers`: calculator, units, currency, time zones.

## Build and check

```sh
cargo build --release
just test        # cargo test --release --workspace + the speed-log parser's tests
just fmt         # cargo fmt --check
cargo clippy     # no new warnings in files you touched
just gate        # speed gate in vdesk: show p95 ≤ 50 ms, key-to-redraw p95 ≤ 25 ms
```

- `providers::actions::tests::keywords_need_the_typed_letters_together` reads this
  machine's real Super-key setting and fails when Sextant holds Super. It is
  environmental; report it, don't "fix" the test around it.
- Run the speed gate at least twice for any change to the view, layout or a provider's
  fast path, and record the load (`uptime`) next to the numbers. It flakes past ~load 15.
  Nothing merges that makes the gate slower without a recorded reason.
- `tools/ai-check.sh` checks Ask AI with stand-in programs and a fake Ollama in vdesk.
- `tools/clipboard-check.sh` and `tools/eds-check.sh` are end-to-end checks for the
  clipboard watcher and the EDS client; run them when you touch those areas.

## Running it

- Test UI in **vdesk** (headless sway, `~/.local/bin/vdesk`), never on the live desktop.
  `tools/speed-gate.sh` shows how: its own `SEXTANT_SOCKET`, scratch `XDG_*` dirs, and
  `SEXTANT_NO_IMPORT=1 SEXTANT_NO_ACCOUNTS=1 SEXTANT_NO_NOTIFY=1` so a test service never
  reads the maintainer's clipboard history, contacts or calendar, or asks about Super.
  `SEXTANT_TRACE=1` logs each key for timing; it is off by default so queries never
  reach a log.
- Without `SEXTANT_SOCKET`, `toggle` talks to the installed service the maintainer is using.
  Restarting or replacing that service, and installing a `.deb` (`just package`, then
  `sudo apt install ../cosmic-ext-sextant_*_amd64.deb`), is the maintainer's call: ask first.
- The service logs to its socket path with a `.log` extension
  (`$XDG_RUNTIME_DIR/cosmic-ext-sextant.log` by default).

## Rendering cost

libcosmic here uses the tiny-skia software renderer, so each redraw costs pixels.
- It draws no native shadows. Stacked translucent layers and outline rings each repaint
  the whole area on every redraw and blew the key budget; the panel shadow is edge strips
  plus small corner tiles for that reason.
- Redraws are limited to damaged rectangles, but a filled shape is rasterized over its
  whole area for every damaged rectangle it touches. Never draw a panel-sized fill: the
  panel background is built from corner blocks, 1 px edges and 48 px bands
  (`layout::panel_pieces`) so each damaged region pays only for the bands under it.
- The surface has one height, the tallest panel's, and the panel is drawn at its top: libcosmic
  shows a resized layer surface squeezed or stretched for a few frames. `src/panel_area.rs`
  tells the compositor the panel's height for clicks and blur. `tools/resize-check.sh` records
  the panel in a nested cosmic-comp and fails on such a frame.
- A new list is painted as one rectangle (`paint_whole`): many overlapping damaged ones cost more.
- A wider or taller surface costs more per redraw: measure with the gate before and after.
- Icons are decoded once and cached; the result list builds only visible rows.

## Conventions

- Sizes go in `layout.rs` as named constants, with pure functions and unit tests where
  there is logic. Colors come from the `Palette`, never literals.
- Tests use hand-written expected values, never values
  computed by the code under test.
- Results that arrive late never move the selected row.

## Git

- Work on `main` for small changes. Larger work goes in a worktree under
  `.worktrees/<name>` on its own branch, merged to `main` when reviewed.
