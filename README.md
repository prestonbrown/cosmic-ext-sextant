# Sextant

A keyboard launcher for the COSMIC desktop. It finds apps, open windows, files, system
actions and Settings pages, answers math, unit, currency and time zone questions, keeps a
clipboard history, and searches the web. It can also pass a question to an AI
command-line tool you have installed, to a model running on your computer through
Ollama, or to a command you write yourself.

A small resident service keeps the launcher ready, so it is on screen within a few
milliseconds of the key press (about 3 ms in the headless test desktop). The first show after
the service starts takes about 130 ms.

![Search results for "fi": apps, actions and a file, with a preview pane](docs/images/launcher.png)

![A unit conversion: 5 miles in km](docs/images/convert.png)

![Clipboard history with a preview of the selected entry](docs/images/clipboard.png)

![Sextant Settings](docs/images/settings.png)

The pictures use made-up apps, files and clipboard entries.

## Install

Download `cosmic-ext-sextant_<version>_amd64.deb` from the
[releases page](https://github.com/prestonbrown/cosmic-ext-sextant/releases) and install it:

```sh
sudo apt install ./cosmic-ext-sextant_0.5.0_amd64.deb
```

The release page also has `SHA256SUMS`. The package is built on Ubuntu 24.04 and installs on
Pop!_OS 24.04, Ubuntu 24.04 and Debian 13 (amd64). It is not tested on a COSMIC session on
those releases; Sextant is developed on Pop!_OS 26.04 (COSMIC 1.12).

The service starts with your next COSMIC session. To use it now, run
`cosmic-ext-sextant toggle`.

### Build from source

You need a Rust toolchain that supports edition 2024, `just`, `pkg-config`, and the
development packages `libxkbcommon-dev` and `libwayland-dev`.

```sh
git clone https://github.com/prestonbrown/cosmic-ext-sextant
cd cosmic-ext-sextant
just package                       # builds ../cosmic-ext-sextant_<version>_amd64.deb
sudo apt install ../cosmic-ext-sextant_*_amd64.deb
```

`just build-release` builds only the binary, in `target/release/`. `just install` copies the
files under `/usr`. A package built on a newer distribution needs that distribution's
C library (glibc); the release package is built on Ubuntu 24.04 for that reason.

## Requirements

- A COSMIC session. Sextant uses COSMIC's window list and shortcut settings.
- Optional: [cosmic-ext-previewer](https://github.com/prestonbrown/cosmic-ext-previewer)
  for the Alt + Space file preview.
- Optional: `plocate` (file search before the first scan ends) and `xdg-utils` (`xdg-open`
  opens files, links and mail).
- Optional, for Ask AI: one of the tools listed under [Ask AI tools](#ask-ai-tools), Ollama,
  or any command you can run.
- Optional: Evolution Data Server and GNOME Online Accounts for contacts and calendar.

## The Super key

The first time the service starts, a notification asks whether Super should open Sextant.
It asks once. If you do not take it, the empty launcher shows a hint on its first five
opens. Later, search "super" and press Enter on **Use Sextant for the Super Key**, or use the
switch in Sextant Settings.

Super and Super+/ run COSMIC's Launcher action. Sextant changes what that action runs: it
writes the `Launcher` line in
`~/.config/cosmic/com.system76.CosmicSettings.Shortcuts/v1/system_actions` and keeps every
other line. The new command starts Sextant, and falls back to the previous launcher if
Sextant is no longer installed.

To undo it, search "super" and press Enter on **Give the Super Key Back to COSMIC
Launcher**, or switch it off in Sextant Settings. By hand, delete the `Launcher:` line from
that file, or set it to `Launcher: "cosmic-launcher",`.

COSMIC Settings chooses which keys open the launcher, not what it runs. To leave Super
alone and give Sextant its own key, add a custom shortcut in Settings, Input devices,
Keyboard, Keyboard shortcuts, Custom shortcuts, with the command `cosmic-ext-sextant toggle`
and a free key such as Super+Space.

## What to type

- **Apps, windows, files, actions, settings pages**: part of the name. "dark", "dnd" and
  "restart" are actions; "bluetooth" opens that Settings page.
- **Answers**: `12*34`, `5 miles in km`, `100 usd to eur`, `3pm pst in london`. Enter copies.
- **Web**: anything else ends in a Google row. Prefixes pick the site: `g`, `ddg`, `gh`,
  `yt`, `w` (Wikipedia), `maps`, `crates`, and `gmail`, `drive`, `cal` for your Google
  account in the browser.
- **Ask AI**: `/ask <question>`, or the "Ask Claude" row above the web row. Enter streams the
  answer, Enter again copies it. Needs an AI tool, Ollama or your own command; see
  [Ask AI tools](#ask-ai-tools).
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

## Ask AI tools

Sextant runs a tool you are already signed in to. It never reads their sign-in files, and
it has no API keys of its own. Tools are found on `PATH`. **Automatic** takes the first one
installed, in this order, then a local Ollama model.

| Tool | Program | Runs with |
|---|---|---|
| Claude | `claude` | no tools, no settings files, no saved session |
| Codex | `codex` | `codex exec` |
| Gemini | `gemini` | `gemini -p` |
| Grok (xAI Grok Build) | `grok` | read-only tools only |
| Qwen Code | `qwen` | plan mode, shell, write and edit tools removed, your permission rules ignored (`--safe-mode`) |
| GitHub Copilot | `copilot` | shell, file write, URL and memory tools denied; no custom instructions |
| Mistral Vibe | `vibe` | only the file reader enabled, and the "ask" policy, which denies any call needing approval |

- Other programs are also called `grok`. Sextant offers it only when `grok --help` mentions
  `--single`, which is xAI's.
- Codex and Gemini run with their own defaults; Sextant does not restrict their tools.
- Qwen Code, Copilot, Vibe and Grok keep their own session history. They have no option to
  turn it off.
- A tool's project instruction files are not read: questions run in a neutral folder.
- **Ollama.** If Ollama is running on this computer with models installed, it appears in
  Settings; pick a model. The row reads "Ask llama3.2, on this computer". Nothing leaves the
  machine. Only the default address `127.0.0.1:11434` is used.
- **Another command.** In Settings choose "Another command", give a name and a command such
  as `my-ai --model {model} {prompt}`. It is split into words once and run directly, never
  through a shell, so the question is one argument whatever it contains. Without `{prompt}`
  the question goes to standard input. `{model}` is the Model box; with no model the word is
  dropped, and the flag before it too. **Check** sends one short test question and says
  "Not found", "No answer" or what it answered. Sextant does not restrict what your
  command does.

## Keys

| Key | Does |
|-----|------|
| Enter | Open the selected row |
| Ctrl + Enter | Show a file in its folder |
| Ctrl + O | Open the selected row with its default app, like Enter |
| Ctrl + Shift + O | Choose an app to open a file with. Lists the apps for its type, the default first; type to find any other app. Escape goes back |
| Alt + Space | Preview the selected file and close Sextant. The key is the one the previewer's quick preview is bound to; needs cosmic-ext-previewer. With the previewer's global shortcut installed, COSMIC takes the key first and the previewer asks Sextant through `cosmic-ext-sextant preview`, which exits 0 whenever Sextant is open |
| Ctrl + 1 … 4 | Apps, Files, Actions, Clipboard only (again for everything) |
| Ctrl + N / Ctrl + P, ↓ / ↑ | Move |
| Ctrl + D | Forget the selected clipboard entry |
| Ctrl + Shift + P | Pin or unpin the selected clipboard entry |
| Escape | Close |
| Click, double-click | Select a row, open it. The actions in the preview pane can be clicked too |
| Wheel | Move |

`kind:file`, `kind:app`, `kind:clipboard`, `kind:people`, `kind:event` and the rest, or a
leading `/file`, narrow one search.

## What Sextant connects to

Sextant itself makes one network connection:

- **Exchange rates.** `https://www.ecb.europa.eu/stats/eurofxref/eurofxref-daily.xml`, the
  European Central Bank's daily euro reference rates. It is fetched when the service starts
  if the cached copy is missing or older than 12 hours, and checked again every hour. The
  request carries no query text. The copy is kept in `~/.cache/cosmic-ext-sextant/`.
  To stop it, switch **Answers** off in Sextant Settings; the service reads that switch
  before each fetch. Rates are for information only. Source: ECB statistics.

Other programs that run only when you ask:

- Enter on a web row opens your browser with `xdg-open`; Sextant sends nothing itself.
- Enter on the **Ask** row runs the chosen tool with your question. Nothing is sent while
  you type. What the tool sends is up to the tool. With Ollama the question goes only to
  `127.0.0.1:11434` on this computer, never through a proxy.
- Contacts and calendar come from Evolution Data Server over the session D-Bus. Sextant only
  reads them; the sync with Google or another provider is Evolution's.
- Previews run the thumbnailers installed on your system on the selected file.

## Stored data

| Where | What |
|---|---|
| `~/.config/cosmic/io.github.prestonbrown.cosmic-ext-sextant/` | Settings |
| `~/.local/share/cosmic-ext-sextant/clipboard/` | Clipboard history |
| `~/.local/state/cosmic-ext-sextant/` | Search history, how often you picked results, whether the Super key question was asked |
| `~/.cache/cosmic-ext-sextant/` | The last exchange rates |
| `~/.cache/thumbnails/` | File preview pictures, in the shared thumbnail cache |
| `$XDG_RUNTIME_DIR/cosmic-ext-sextant.sock` and `.log` | The service's socket and log |

Clipboard history keeps text, images and file lists for 30 days by default (change it in
Settings). Copies that a password manager marks as secret are not recorded. The first time
the service starts it imports the history of the COSMIC clipboard applet, if there is one.
The log records each show with its latency, the size of the file index, and clipboard and
account status. It does not record queries unless `SEXTANT_TRACE=1` is set.

## Known limits

- There is no Flatpak: cosmic-comp does not give a sandboxed app the layer-shell and window
  list protocols a launcher needs, and a workaround through `flatpak-spawn` would defeat the
  sandbox.
- It searches file and folder names, not file contents.
- It is a launcher, not a window switcher: windows are one kind of result.
- COSMIC only. Other wlroots compositors may work and are not tested.
- It has been tested in a headless desktop and on the author's COSMIC machine. Items that
  need a real COSMIC session are in `docs/COSMIC-CHECKLIST.md`.

## Stop the service

Escape closes the launcher; the service keeps running. To stop it, run
`cosmic-ext-sextant quit`. It starts again at your next login, or at the next
`cosmic-ext-sextant toggle`.

## Uninstall

Super keeps working after removal: it falls back to the launcher it ran before. To clean
up the shortcut too, give the Super key back first (search "super", **Give the Super Key
Back to COSMIC Launcher**). Then:

```sh
sudo apt remove cosmic-ext-sextant
```

`apt remove` keeps the autostart entry in `/etc/xdg/autostart`, which does nothing without
the program; `apt purge` removes it. Your history and clipboard entries stay in
`~/.local/state/cosmic-ext-sextant` and `~/.local/share/cosmic-ext-sextant` until you delete
those folders.

## Development

- `just test`: unit tests and the speed log parser's tests.
- `tools/check-deb-local.sh`: builds the .deb in an Ubuntu 24.04 container and installs and removes it on Ubuntu 24.04 and Debian 13 (needs Docker).
- `scripts/gen-third-party.py`: rewrites `THIRD-PARTY-LICENSES.md`.
- `tools/speed-gate.sh`: measures show and keystroke latency in a headless desktop
  against the budgets in `docs/PLAN.md`.
- `docs/DESIGN.md` covers the design. `docs/COSMIC-CHECKLIST.md` lists the checks that
  need a real COSMIC session.

Licenses of the Rust crates Sextant is built from are in `THIRD-PARTY-LICENSES.md`.

License: GPL-3.0-or-later for Sextant's own source. Three crates it links are GPL-3.0-only, so the built program and the package are distributed under GPL-3.0.

COSMIC is a trademark of System76, Inc. Sextant is an independent project and is not
affiliated with or endorsed by System76.
