# Sextant

A fast launcher for the COSMIC desktop: apps, open windows, files, quick answers
(math, units, currency, time zones), system actions, clipboard history, web search and
one-shot AI answers through the Claude, Codex or Gemini command-line tools.

It runs as one small resident service, so it is on screen within a few milliseconds of
the key press.

## Install

```sh
just package                       # builds ../cosmic-ext-sextant_<version>_amd64.deb
sudo apt install ../cosmic-ext-sextant_*_amd64.deb
```

The service starts with your next COSMIC session. To use it now, run
`cosmic-ext-sextant toggle`.

To open Sextant with Super, open it, search "super" and press Enter on **Use Sextant for
the Super Key**. **Give the Super Key Back to COSMIC Launcher** undoes it.

## Settings

Search "sextant settings" (or run `cosmic-ext-sextant settings`) to choose the AI tool and
model, turn clipboard recording off, set how long copies are kept, clear the history,
switch result categories off, and take or give back the Super key. Changes apply to the
running service at once.

## Keys

| Key | Does |
|-----|------|
| Enter | Open the selected row |
| Ctrl-Enter | Show a file in its folder |
| Ctrl-Y | Preview a file |
| Ctrl-1 … 4 | Apps, Files, Actions, Clipboard only (again for everything) |
| Ctrl-N / Ctrl-P, ↓ / ↑ | Move |
| Ctrl-D | Forget the selected clipboard entry |
| Ctrl-Shift-P | Pin or unpin the selected clipboard entry |
| Escape | Close |

`kind:file`, `kind:app`, `kind:clipboard` and the rest, or a leading `/file`, narrow one
search.

## Uninstall

Give the Super key back first (search "super", **Give the Super Key Back to COSMIC
Launcher**). Otherwise Super keeps pointing at Sextant after it is gone. The package
can't undo that, because the shortcut lives in your own COSMIC settings. Then:

```sh
sudo apt remove cosmic-ext-sextant
```

Your history and clipboard entries stay in `~/.local/state/cosmic-ext-sextant` and
`~/.local/share/cosmic-ext-sextant` until you delete those folders.

## Development

- `cargo test --release`: unit tests.
- `tools/speed-gate.sh`: measures show and keystroke latency in a headless desktop
  against the budgets in `docs/PLAN.md`.
- `docs/DESIGN.md` covers the design. `docs/COSMIC-CHECKLIST.md` lists the checks that
  need a real COSMIC session.

License: GPL-3.0-or-later.
