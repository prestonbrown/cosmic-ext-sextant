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

The first time the service starts, a notification asks whether Super should open Sextant.
Later, search "super" and press Enter on **Use Sextant for the Super Key**, or use the
switch in Sextant Settings. **Give the Super Key Back to COSMIC Launcher** undoes it.

Super and Super+/ run COSMIC's Launcher action. Sextant changes what that action runs,
and falls back to the previous launcher if Sextant is no longer installed.

### By hand

COSMIC Settings sets which keys open the launcher, not what it runs. To change it yourself,
set this line in `~/.config/cosmic/com.system76.CosmicSettings.Shortcuts/v1/system_actions`:

```
Launcher: "cosmic-ext-sextant toggle",
```

To keep Super for COSMIC Launcher and give Sextant its own key, add a custom shortcut in
Settings → Input devices → Keyboard → Keyboard shortcuts → Custom shortcuts, with the
command `cosmic-ext-sextant toggle` and a free key such as Super+Space.

## What to type

- **Apps, windows, files, actions, settings pages**: part of the name. "dark", "dnd" and
  "restart" are actions; "bluetooth" opens that Settings page.
- **Answers**: `12*34`, `5 miles in km`, `100 usd to eur`, `3pm pst in london`. Enter copies.
- **Web**: anything else ends in a Google row. Prefixes pick the site: `g`, `ddg`, `gh`,
  `yt`, `w` (Wikipedia), `maps`, `crates`, and `gmail`, `drive`, `cal` for your Google
  account in the browser.
- **Ask AI**: `/ask <question>`, or the "Ask Claude" row above the web row. Enter streams the
  answer, Enter again copies it. Needs the `claude`, `codex` or `gemini` command-line tool.
- **Contacts and calendar**: names and meeting words, below apps. They come from Evolution
  Data Server, so add your account in GNOME Online Accounts (`gnome-online-accounts-gtk`).
  On Google's sign-in page, allow every permission. If an account stops syncing, Sextant
  shows "Contacts and calendar can't sync" when it opens; Enter opens Online Accounts.
- **History**: Up on an empty field brings back earlier searches.

## Settings

Search "sextant settings" (or run `cosmic-ext-sextant settings`) to choose the AI tool and
model, turn clipboard recording off, set how long copies are kept, clear the history,
switch result categories off, and take or give back the Super key. Changes apply to the
running service at once.

## Keys

| Key | Does |
|-----|------|
| Enter | Open the selected row |
| Ctrl + Enter | Show a file in its folder |
| Alt + Space | Preview the selected file and close Sextant. The key is the one the previewer's quick preview is bound to; needs cosmic-ext-previewer. With the previewer's global shortcut installed, COSMIC takes the key first and the previewer asks Sextant through `cosmic-ext-sextant preview`, which exits 0 only when Sextant is showing a file row and handed it over |
| Ctrl + 1 … 4 | Apps, Files, Actions, Clipboard only (again for everything) |
| Ctrl + N / Ctrl + P, ↓ / ↑ | Move |
| Ctrl + D | Forget the selected clipboard entry |
| Ctrl + Shift + P | Pin or unpin the selected clipboard entry |
| Escape | Close |

`kind:file`, `kind:app`, `kind:clipboard`, `kind:people`, `kind:event` and the rest, or a
leading `/file`, narrow one search.

## Log

The service logs to `$XDG_RUNTIME_DIR/cosmic-ext-sextant.log`: each show with its latency,
the file index size, clipboard and account status. Run `cosmic-ext-sextant serve` in a
terminal to watch it there instead.

## Uninstall

Super keeps working after removal: it falls back to the launcher it ran before. To clean
up the shortcut too, give the Super key back first (search "super", **Give the Super Key
Back to COSMIC Launcher**). Then:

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
