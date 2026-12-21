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

When the service starts, a notification asks whether Super should open Sextant. COSMIC
draws no buttons on it: clicking the card opens Sextant Settings, where the switch is. The
card shows for a few seconds, then waits in the notification history. Choosing "Not now",
dismissing the card with its X, or using the switch in Settings ends the question. If the
card goes away any other way, the next service start asks again, up to three starts in all.
After that, the empty launcher shows a hint on its first five opens. Later, search "super"
and press Enter on **Use Sextant for the Super Key**, or use the switch in Sextant Settings.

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

**What is sent.** Your question and one fixed line asking for a short plain answer, only
after you press Enter. Sextant sends nothing else. What a tool then sends on to its
provider is the tool's own doing.

**Where it runs.** Each question starts in a new, empty folder under
`$XDG_RUNTIME_DIR/cosmic-ext-sextant-ask/` (readable by you alone), removed afterwards.
There is no project to read, so no project instruction files apply and no folder listing
goes into the request.

**What each tool is prevented from doing.** The flags below come from each tool's own
documentation and source, read for this release. Claude is the only one
of them that has been used for real so far. If a tool's documentation does not
show that a question cannot change files or reach its MCP servers, the tool is not in the
list; "Another command" can still run it.

| Tool | Question goes by | Limits set | Still possible |
|---|---|---|---|
| Claude (`claude`) | command line, so other users can see it in the process list while it runs | no built-in tools, no MCP servers, no settings files, no slash commands, no saved session | nothing beyond the model's answer |
| Codex (`codex exec`) | standard input | read-only sandbox; your config file (where MCP servers are set) and rules files ignored; nothing saved | reads files its sandbox allows; your default model and provider in its config are ignored; its own global instruction files may still load |
| Gemini (`gemini`) | standard input | every tool denied by a policy file written for the question; no extensions; default approval mode | its global memory files may still load; `@path` in a question sends that file |
| Grok (`grok`, xAI Grok Build) | a file in the working folder | only the file reader offered, and a rule denying every tool | its global files may still load |
| Qwen Code (`qwen`) | standard input | safe mode (no MCP servers, your permission rules ignored), plan mode, shell, write and edit removed, zero tool calls | its documentation says safe mode keeps the other built-in tools and a zero budget "limits tool execution", so it may still read files or fetch pages |
| GitHub Copilot (`copilot`) | standard input | only the file viewer offered, with read, shell, write, URL and memory denied; no MCP servers, built-in ones included; no custom instructions | `@name` in a question includes that file |
| Mistral Vibe (`vibe`) | standard input | only the file reader enabled; the "ask" policy denies any call needing approval | the file reader can read any file you can |

- Sextant does not turn off session history for Qwen Code, Copilot, Vibe and Grok.
- Gemini is not offered when `/etc/gemini-cli/policies` holds `.toml` files: Gemini then
  ignores the policy Sextant gives it. With Gemini's Folder Trust setting on, Gemini
  refuses to run in the new folder, and the answer panel shows its message.
- Other programs are also called `grok`, `copilot` and `vibe`. Sextant offers each only
  when its `--help` mentions `--single`, `--available-tools` or `--enabled-tools`, the
  options Sextant relies on. A version without them is not offered.
- A tool starts with the launcher's whole environment, since it needs it to sign in. That
  includes variables meant for other services. Copilot does not get `COPILOT_ALLOW_ALL`.
- An answer is cut at 256 KB ("The answer was too long"). When an answer is dismissed, or
  Sextant quits, the tool and anything it started are told to stop, and killed half a
  second later if they are still running.
- Sextant does not restrict what a tool does beyond the flags above.
- **Ollama.** If Ollama is running on this computer with models installed, it appears in
  Settings; pick a model. The row reads "Ask llama3.2, on this computer". Models that
  Ollama runs in its own cloud are not listed. Only the default address `127.0.0.1:11434`
  is contacted, with no proxy, and a redirect is never followed.
- **Another command.** In Settings choose "Another command", give a name and a command such
  as `my-ai --model {model} -- {prompt}`. It is split into words once and run directly,
  never through a shell, so the question is one argument whatever it contains. A question
  that starts with `-` is read as an option unless the command has `--` before `{prompt}`.
  With `{prompt}` the question is on the command line (visible to other users, and limited
  to about 128 KB); without it the question goes to standard input. `{model}` is the Model
  box; with no model the word is dropped, and the flag before it too. A program is a name
  on `PATH`, a full path, or `~/` followed by a path. **Check** sends one short test
  question and says "Not found", "No answer" or what it answered. Sextant does not
  restrict what your command does.
- **Your own API key.** In Settings choose "Your own API key", pick OpenAI-compatible or
  Anthropic, and fill in the address, the model and the key. OpenAI-compatible means
  `{address}/chat/completions` with a bearer key (OpenAI, OpenRouter, LM Studio, vLLM and
  others); an address with no path gets `/v1`. Anthropic uses `{address}/v1/messages`. The
  key is typed into the Key box (Enter or **Save key**) and kept in the Secret Service
  keyring (GNOME Keyring, KeePassXC), never in a settings file or a log. It is saved for
  one address: change the address and Sextant asks for that address's key instead of
  sending the old one. The answer streams in. Addresses must start with `https://`;
  `http://` works only for this computer (`localhost`, `127.0.0.1`, `[::1]`). Redirects are
  never followed. `HTTPS_PROXY` and the other proxy variables apply to remote addresses.
  Certificates are checked against the system's authorities (`SSL_CERT_FILE` or the usual
  bundle files), then a bundled list, so a gateway with a private CA works once the CA is
  installed. Addresses with a query (`?api-version=`, as Azure OpenAI uses) are not supported.
  The keyring session is encrypted when the keyring allows it. An answer that stops at the
  model's length limit says so.
  Every failure is one line: key refused, address or model not found, too many requests,
  no network, keyring locked or missing. Sextant never opens the keyring's own unlock
  prompt; unlock the keyring and ask again. Automatic never chooses this: questions leave
  the computer only when you choose it.
- Each tool keeps its own model. Changing the tool in Settings does not carry the Model
  box across.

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
  `127.0.0.1:11434` on this computer, never through a proxy and never after a redirect. With
  your own API key it goes to the address in Settings, with the key for that address.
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
- A copied image or file thumbnail over 36 megapixels, or more than 16,384 pixels on a side, shows
  no picture. A very tall full-page screenshot can hit the side limit.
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
