# Sextant design

Sextant (`cosmic-ext-sextant`) is a keyboard launcher for the COSMIC desktop, in the
spirit of Raycast and macOS Spotlight. It replaces `cosmic-launcher` on the Super key.

## Intent

COSMIC's launcher finds apps and windows and does basic math, and that is all. People
coming from a Mac expect one box that answers: it launches apps, finds files, converts
units and currencies, tells the time elsewhere, runs actions by short keys, and keeps a
clipboard history. Raycast users also expect extensions and AI.

Sextant must feel instant. A launcher that lags behind typing gets abandoned, so speed
is a requirement with a number on it, checked by a test on every build.

It has to work well with no setup: no indexing wait, no account, no settings to touch
before it is useful.

## Goals

1. **Speed, measured.**
   - The window is drawn within **50 ms** of the key press.
   - Each keystroke is redrawn by the next screen refresh: no visible lag while typing.
   - Both are measured by an automated test (see Testing). A build that misses them fails.
2. **First release: macOS Spotlight parity**, plus apps, windows, math, units, currency
   and time zones. The parity table is below.
3. **Looks like COSMIC.** libcosmic widgets, the user's theme, font and density.
   It is indistinguishable from a first-party COSMIC app.
4. **Extensible.** Others can write extensions. Second release: run existing Raycast
   extensions.
5. **AI with no new account.** It uses the user's existing Claude, Codex, Gemini, Grok,
   Qwen Code, Copilot or Vibe
   sign-in by calling the CLI they already installed. Settings can override this.
6. **Ships as a .deb.** There is no Flatpak: cosmic-comp withholds layer-shell, toplevel info
   and data-control from sandboxed clients, so a sandboxed Sextant cannot show its panel, list
   windows or read clipboard history. Tested in a nested cosmic-comp: `--socket=wayland` gives a
   client with none of those globals and no panel; a socket handed in by a host launcher
   (`WAYLAND_SOCKET`) shows the panel but is one connection only, and no COSMIC launch path
   provides it; running the Flatpak's binary on the host through `flatpak-spawn --host` works
   but needs `--talk-name=org.freedesktop.Flatpak`, which defeats the sandbox, and runs against
   host libraries. A Flatpak needs a COSMIC protocol that grants a sandboxed client these
   globals, for example by app id.

## Non-goals

- Full-text search of file contents in the first release. Spotlight does this through a
  system index Linux distributions don't ship by default. Sextant searches file and
  folder names.
- Replacing the window switcher (Alt-Tab). Window search is a result type, not a switcher.
- Platforms other than COSMIC. It may run on other wlroots compositors; that is not
  tested or supported.
- A Raycast-store account, sync, or teams features.

## Anti-goals (failure even if everything works)

- **Feeling slower than cosmic-launcher**, for any reason, on any query.
- **Background cost you notice.** No indexer pinning a CPU, no gigabytes of cache.
  Vicinae's indexer ran at 100% CPU and wrote 2.3 GB. Sextant's budget is under
  50 MB resident when idle, and under 200 MB of disk.
- **Not looking like COSMIC**: a different font size, its own theme, web-view rendering.
- **Reading other apps' credential files.** Sextant never opens `~/.claude`,
  `~/.codex` or `~/.gemini` token files. It runs the CLI and lets the CLI authenticate.
  It holds no API keys and calls no online AI service itself.
- **Sending anything off the machine without the user asking.** Currency rates are
  the only automatic network call. It goes to a public rate feed and carries no query text.
  Web suggestions are off by default. Query text goes to an online account (Gmail, Drive)
  only after the user turns that account's search on, and never for one- or two-letter queries.

## Findings that shaped the design

**Vicinae** (evaluated 2026-12-16) is the closest existing project: C++/Qt 6 with QML,
plus a Node.js shim that runs Raycast extensions. Its Raycast compatibility works:
Hacker News, Google Translate and Kill Process ran. But it does not look like COSMIC,
it used 625 MB across its processes, and its file indexer used 100% CPU and 2.3 GB of
disk. It also got the date wrong in a time-zone conversion. It is GPLv3 and mostly
one developer's work. Sextant borrows the idea of its extension shim, not its code
structure.

**The throwaway spike** (a separate prototype) measured a libcosmic layer-shell overlay in
headless sway, from the show command to the first `wl_surface.attach` in a
`WAYLAND_DEBUG` trace:

| | Software renderer | GPU renderer (wgpu) |
|---|---|---|
| Show → first frame, 11 shows | median 2.8 ms, first show 9.4 ms | median 44 ms, first show 859 ms |
| Resident memory | 25 MB | 242 MB |
| Key press → redrawn frame, 48 keys | median 14 ms, max 24 ms | not measured |

The GPU renderer sets itself up again each time a surface is created and misses the
budget. **Sextant uses libcosmic's software renderer** (tiny-skia; libcosmic without
the `wgpu` feature).

The spike also showed the search field must be focused after the surface's first frame.
A focus task issued when the surface is created runs before the surface exists, and
typed keys go nowhere.

**COSMIC hooks** (checked against the installed cosmic-comp):
- The Super key runs the `Launcher` system action. Its command is set in
  `~/.config/cosmic/com.system76.CosmicSettings.Shortcuts/v1/system_actions`, the same
  file COSMIC uses for the window switcher and other system actions. Sextant sets
  `Launcher: "cosmic-ext-sextant toggle"`, with the user's consent.
- cosmic-comp provides `zcosmic_toplevel_info_v1` and `zcosmic_toplevel_manager_v1`
  (window list and activation), `ext_foreign_toplevel_list_v1`, `ext_workspace_manager_v1`,
  and both `ext_data_control_manager_v1` and `zwlr_data_control_manager_v1` (clipboard
  history). The 1.12 binary has no `COSMIC_DATA_CONTROL_ENABLED` gate, which an older
  community clipboard applet needed. It also provides `zwp_virtual_keyboard_manager_v1`,
  so a clipboard item or snippet can be pasted into the window that had focus.
- xdg-desktop-portal-cosmic implements Screenshot and ScreenCast, for screenshot,
  record-screen and copy-text-from-screen actions.

## Architecture: one resident process

Chosen approach (B): a new libcosmic app running as a single resident service. Search
providers run inside the process. The alternatives were a pop-launcher plugin set behind
cosmic-launcher (A: no control over the UI or speed) and a separate frontend and backend
(C: an IPC hop on every keystroke).

```
Super ──► cosmic-comp ──► `cosmic-ext-sextant toggle` (tiny client, ~2 ms)
                                   │  Unix socket $XDG_RUNTIME_DIR/cosmic-ext-sextant.sock
                                   ▼
        ┌──────────────── cosmic-ext-sextant serve (resident) ────────────────┐
        │  libcosmic app, no main window, software renderer                   │
        │  layer surface: Overlay, exclusive keyboard, on the active output   │
        │                                                                      │
        │  Query engine ── fans out each keystroke to providers ── merges,    │
        │  ranks, streams results to the view                                  │
        │                                                                      │
        │  Providers (in-process): apps · windows · files · calc · units ·    │
        │  currency · time · clipboard · actions · settings · web · history   │
        │                                                                      │
        │  Out of process, started on demand: extension host (Node) ·         │
        │  AI CLIs (table in src/ai/tools.rs) · Ollama on 127.0.0.1           │
        └──────────────────────────────────────────────────────────────────────┘
```

- **Startup.** The service starts with the session (an XDG autostart entry) and keeps
  provider data warm: the app list, the window list, the filename index, rates.
- **Show.** `toggle` sends `show <timestamp>` on the socket. The service creates the layer
  surface (pattern from cosmic-previewer `src/overlay.rs`), focuses the field on the
  first frame, and records show latency from the client's timestamp.
- **Hide.** Escape, focus loss or launching something destroys the surface. Query state
  is kept for a short time so reopening restores the last query (as Spotlight does).
- **No service running.** `toggle` starts `serve` and retries. The first show is then
  slow, and that is accepted.

### Query engine

- Each keystroke starts a new query generation. Results from older generations are dropped.
- Providers implement one trait:

  ```rust
  trait Provider: Send + Sync {
      fn id(&self) -> ProviderId;
      /// Synchronous fast path: must return within 1 ms (apps, calc, units, time).
      fn query_now(&self, q: &Query) -> Vec<Item>;
      /// Optional slow path (files, clipboard search, web, extensions); results stream in.
      fn query_later(&self, q: &Query, gen: Generation, tx: ResultSender) {}
      fn activate(&self, item: &Item, how: Activation) -> Task;
  }
  ```

- The first frame after a keystroke contains every fast-path result. Slow results arrive
  in later frames without moving the selected row: new rows go below it, and the
  selection never jumps. Until the user moves, a file that matches as typed does take the
  top and the selection from a typo match or the web row.
- **Ranking**: match quality (prefix, word start, fuzzy), then how often and how
  recently the user picked that item for a similar query (frecency, stored on disk).
  A quick answer (math, conversion, time) takes the top row when the query parses as one.
- **Typos**: a name that doesn't match may still match with one query word of four or more
  letters one edit off (a letter added, dropped or replaced, or two neighbors swapped). The
  first letter must be right unless the first two are swapped; words with digits are strict.
  While still typing (five letters or more, second letter right) the edit is measured against
  the word's beginning. Typo matches of every kind rank below every strict match and above the
  AI and web rows, whole words first within a kind, and frecency only orders them among
  themselves. Names only: app, window, action, setting, contact and nickname, event title.
  Files try it only when no file matches strictly. Clipboard text and other details stay strict.

### Rendering budget

Software rendering cost grows with the window's pixel area and with icon decoding.
- Icons are decoded and scaled once, at startup or the first time they're seen, and kept
  as pixel buffers at the display scale.
- The result list is virtualized: only visible rows are built.
- The preview pane renders lazily, after the result list has drawn.
- The speed test runs with a full result list, icons and the preview pane, not a
  text-only window.

## First release: Spotlight parity

Checked against Apple's Mac User Guide for macOS Tahoe 26 (pages listed under Sources).
Apple's default guide pages already describe macOS 27. Its additions (dictionary,
Space-bar Quick Look, `15% of 85`) are marked "27".

| Spotlight (macOS 26) | Sextant |
|---|---|
| Open with Command-Space, or a menu bar icon | Super (the `Launcher` action). An optional panel applet comes later |
| Window can be dragged and resized | Resizable. Size and position are remembered. Not draggable (layer surface) |
| Up Arrow recalls previous searches | Same, when the field is empty |
| Results as you type, top matches first | Same |
| Apps | Desktop entries (`XDG_DATA_DIRS`, Flatpak exports), plus their desktop actions ("New Private Window") |
| Files and folders by name | Own filename index of home and mounted volumes; see Files |
| Mail, contacts, events, reminders | Contacts, events and tasks through Evolution Data Server; mail and Drive through online accounts. See Accounts |
| Images, movies, music, audio, PDFs, presentations, fonts, bookmarks | File kinds by MIME type; fonts via fontconfig; bookmarks from Firefox and Chromium profiles |
| System Settings (`kind:settings`) | COSMIC Settings pages, opened directly to the page |
| Browse modes: Command-1 apps, 2 files, 3 actions, 4 clipboard | Ctrl + 1 to Ctrl + 4, with buttons, same order |
| Dynamic category buttons under the field | Same: chips for the kinds in the current results |
| `kind:` filters and `/type` shortcut | Same keywords: app, folder, image, pdf, settings and so on |
| `author:`, `title:`, `name:`, `tag:`, `contains:` | `name:` and `title:` (name match). The others need content indexing (non-goal) |
| Tab after an app name searches inside the app | Tab after a provider's name scopes the search to it (Files, Clipboard, Settings, an extension) |
| Calculations | Calculator: arithmetic, percent (27), powers, roots, functions, constants, hex and binary; the answer is copied with Enter |
| Currency: `$100`, `100 yen`, `300 krone in euros` | Same, from daily cached rates; works offline with the last rates and shows their date |
| Temperature and measurements: `98.8F`, `32 ft to meters` | Same, with a full unit table, including data sizes and speeds |
| World clock: `time in Paris`, `Japan local time` | Same, plus `3pm PST in London`, getting the day right |
| Actions, "hundreds of them", run with fields filled in | Built-in actions (lock, sleep, log out, toggle dark mode, Do Not Disturb, screenshot, empty trash, eject…) and app desktop actions. Shortcuts-app equivalent: user scripts (as in pop-launcher's scripts) |
| Quick keys (`ft Ashley`), suggested after one use | Same: user-assigned short keys for any item or action, with a suggestion after first use |
| Clipboard history: search, copy, clear | Same, through data control; images and files included; retention setting; excludes password-manager copies (`x-kde-passwordManagerHint` and similar) |
| Ask Siri | Ask AI: one-shot answers in the first release. See AI |
| Hold Command to show a file's location | Hold Alt to show the path; Ctrl + Enter opens the containing folder |
| Open a file with another app | Ctrl + Shift + O lists the apps for the file's type (from `gio`), the default first; typing ranks every app that takes files by match |
| Drag a result to copy it | Drag a file result out to a file manager |
| Live Text in images | Not in the first release |
| Settings: result categories on or off | Same, per provider |
| Search Privacy: excluded folders | Same; hidden folders and `.gitignore`d trees are excluded by default |
| Clear clipboard history | Same |
| Dictionary (27) | Offline word lookup via `dict` if installed; otherwise hidden |
| Space-bar Quick Look (27) | Shift-Space opens cosmic-ext-previewer on the selected file (plain Space types into the query) |

Plus, beyond Spotlight:
- **Empty query**: before you type, the list shows recent files, pinned apps and folders, and
  recently closed apps to reopen (an idea from Stardock Start11).
- **Paste from the clipboard history** straight into the window that had focus (virtual keyboard),
  not just copy.
- **Windows**: every open window by title and app, activated across workspaces.
- **Web search fallback**: "Search the web for …" as the last row, with the default browser
  and a configurable engine. Shortcut keywords (`g`, `ddg`, `gh`…) as quick keys.
- **Commands**: `>` runs a shell command in the user's terminal; see Commands.

### Quit and force quit

- `quit NAME` closes a program the normal way: its windows are asked to close through the
  compositor, so it can ask about unsaved work. A program with no window gets SIGTERM. Windows
  belong to a program by desktop ID, `StartupWMClass` or program name. While some window belongs to
  no program, any program that shows none may own it: its row says it ends without asking.
- `kill -9 NAME` (or `-KILL`, `-TERM`, any signal) is the same as `kill NAME`.
- Still there 5 s after `quit`: a notification with a "Force quit" button. With a window left it
  says the program may be asking to save. A program that was never signaled or asked, because a
  window turned up that may be its, is said not to have been asked.
- The popup may draw no button. With a window open, a click on the card raises it. With none, a
  click opens Sextant with one row, "Force quit <name>", for the processes held at `quit`. The row
  is not chosen (Down, then Enter) and goes when they end or after the 5 minutes.
- The card stops being answered after 5 minutes, or when the notification service changes owner.
- `kill NAME` is SIGKILL. The row says how many processes end and that unsaved work is lost.
- Both act only on the processes listed when the row was chosen, and what those started that is
  still the same program.
- Rows that are never chosen for the user (Enter does nothing until a move): every row with no
  name typed, a `kill` row whose name was not typed in whole words, and a `quit` row that ends
  without asking or ends other programs with it (a tmux or screen server). While program rows are
  listed, the web search is not chosen in their place.
- One row per program. A process in an app's systemd unit (`app-<id>-<n>.scope`,
  `app-<id>@<name>.service`, `snap.<name>.<app>-<id>.scope`) belongs to that app when it descends
  from the unit's first process or carries a name of the app's (not a shell's or interpreter's),
  and does not run in a terminal. An app started by another app, one with its own desktop entry, is
  its own row with what is below it. The
  rest of the unit, such as what a closed terminal tab left behind, is grouped like other processes:
  with the parent that started it, stopping at shells and apps. A tmux or screen server is always
  its own row, with how many processes end with it. Scripts without a desktop entry are told apart by their file.
  Separate runs of one program are counted. Memory is the sum of anonymous resident memory.
- Never offered: other users' processes; the desktop, found by where it runs (`init.scope`,
  `session.slice`, the desktop's units, children of `cosmic-session`, `cosmic-comp` and
  `cosmic-panel`, except apps a compositor shortcut started) and by a list of names, also checked
  against the unit's app; Sextant; shells. A name is compared cut to 15 letters only when the cut
  short name is all there is, so `cosmic-settings` is offered and `cosmic-settings-daemon` is not.
- The process list is read off the UI thread, and only once the words are typed. Each process is
  held by a pidfd and compared by start time before it is signaled.

### Commands

- `> command` (also `:`, `t:` and `run `) lists the command and earlier ones, nothing else. With
  nothing typed after the mark, no earlier command is chosen until the user moves to it.
- Enter runs it in a terminal through `$SHELL -ic`, which stays open afterwards. Shift + Enter runs
  it without a terminal, in a systemd scope of its own, so it outlives Sextant's service and
  `kill` can find it; only a failure is reported, with its exit code.
- The command reaches the shell through the environment (a private file in `$XDG_RUNTIME_DIR` for
  a terminal), so the process list does not show it. The shell takes it out of the environment
  before running it. A file left behind is removed at the next start. The systemd scope has a fixed
  description, so the journal does not get the command line.
- Terminal: the one set in COSMIC, then `xdg-terminal-exec`, then `$TERMINAL`, then `cosmic-term`.
  One that does not take up the command within 10 s is reported.
- Earlier commands are kept in `$XDG_STATE_HOME/cosmic-ext-sextant/commands.txt`, this user only.
  Ctrl + D removes one and Clear history removes all. Two spaces after `>` keep a command out.
- Deleting is immediate on screen and can be undone. The launcher only hides what was removed
  until its Undo line goes or the launcher closes; a history cleared from Settings is held by
  the service for 10 s. A service that stops first leaves the entries where they were.

### Files

A launcher that waits for an index fails "out of the box". Sextant:
- Answers file queries at once from `plocate`'s database when it exists (installed by
  default on Pop!_OS; updated daily), filtered to the user's readable paths.
- Builds its own filename index of home in the background at idle CPU and I/O priority,
  held in memory as two name arenas (as written, and folded for case-insensitive search) plus
  12 bytes per entry. It skips what a source search tool skips: hidden entries, whatever a
  git repository's ignore files exclude, `node_modules`, `__pycache__` and folders tagged
  `CACHEDIR.TAG`. Measured on the author's home: 360k entries, 19 MB, a 3.6 s scan (925k entries
  and 80 MB before build output was skipped); a three-letter search takes 0.3 to 3 ms on the
  worker. Watching every directory with inotify does not scale: it rescans when the
  launcher opens and the index is over 5 minutes old, and every 30 minutes regardless.
  Mounted volumes and an on-disk copy for instant start are still to do.
- File search runs on a worker thread from two letters up. File rows arrive after the
  instant rows and rank below them, so nothing the user is looking at moves.
- Combines the two, newest first, until its own index is complete.
- Empty query: lists up to 10 recently used files from `$XDG_DATA_HOME/recently-used.xbel` (the
  list GTK apps write), newest use first, skipping files that no longer exist. The worker reads
  the list at start and on each empty query; a show draws the rows from the last read, then the
  fresh read replaces them. Rows rank in list order whatever frecency says.
- Budget: the whole home index under 100 MB on disk, and the scan never above one core
  at idle priority.

## Accounts: Google and others

Goal: search Gmail, Google Drive, Google Calendar and Google Contacts from Sextant, as
fast as local results where possible. Other account types follow the same path.

Three ways in, used in this order:

1. **GNOME Online Accounts (GOA) plus Evolution Data Server (EDS)**. Both are installed on
   Pop!_OS. On COSMIC, accounts are added with `gnome-online-accounts-gtk`, also installed;
   Sextant's settings open it. GOA's Google sign-in already requests calendar, CardDAV,
   Drive, Gmail (`https://mail.google.com/`) and Tasks scopes (read from the installed
   `libgoa-backend`). Then:
   - **Contacts, calendar, tasks**: EDS syncs them to a local cache. Sextant reads them
     over EDS's D-Bus interface at startup and on change, and searches them locally.
     They are fast-path results with no network call per keystroke.
   - **Drive**: Sextant gets a token from GOA (`org.gnome.OnlineAccounts.OAuth2Based.GetAccessToken`)
     and mirrors Drive file *names and metadata* into its own index with the Drive
     changes feed: one full listing, then incremental updates. Name search is then
     local and instant. "Search Drive contents for …" is a live API query, run only on
     Enter or in Drive scope.
   - **Gmail**: too large to mirror. Live `messages.list` search with Gmail's own query
     syntax, as a slow-path provider: in Mail scope (Tab or `kind:email`) it runs after
     typing pauses for 250 ms; in the main list it shows one "Search Gmail for …" row
     that runs the search on Enter. Results show sender, subject and date, and open in
     the browser at that message.
   - The same route covers Microsoft 365 and Nextcloud (calendar and contacts via EDS,
     files via GOA's WebDAV and Graph support), for the account types GOA offers.
2. **The user's own Google OAuth client**, for when GOA isn't installed or its token can't
   be used. As rclone does, the user creates a client ID in Google Cloud and pastes it into
   Settings. Sextant cannot ship its own client for Gmail or Drive: those are Google
   restricted scopes, and a public app using them needs Google's verification and a
   yearly security assessment.
3. **Browser handoff, no sign-in**: "Search Gmail / Drive / Calendar for …" rows that
   open the web search in the default browser. Always available. It works on day one
   with no setup.

Tokens are never stored by Sextant when GOA provides them. A user-supplied client's
refresh token goes in the Secret Service keyring.

## Second release

- **Extensions**: a native extension API plus Raycast extension compatibility (below).
- **AI chat**: a follow-up conversation view on top of the first release's one-shot answers.
- **Snippets**: text expansion. It needs a way to type into other apps; COSMIC's
  virtual-keyboard and input-method support decide what is possible.
- **File content search**, if a cheap index turns out to be possible (Recoll or
  Tracker if installed; Start11 uses the Everything indexer on Windows).
- **Copy text from screen** (Live Text): Screenshot portal region, then OCR (`ocrs` or
  Tesseract), then the clipboard.

### Raycast extension compatibility

Raycast extensions are React components written against `@raycast/api` (MIT, on npm).
The host renders their component tree as native UI. To run them:

- An **extension host** process: Node.js, started the first time an extension is used and
  stopped after a period of inactivity. The launcher's speed never depends on it.
- A Sextant implementation of `@raycast/api` and `@raycast/utils` with a custom React
  reconciler. It serializes the tree (List, Detail, Form, Grid, ActionPanel, Toast…)
  as JSON over stdio. Sextant renders it with libcosmic widgets, so extensions look like COSMIC.
- Extension source and builds come from the public `raycast/extensions` repository (MIT).
  Whether to use Raycast's store API for browsing, or build a catalog from the repository,
  needs a check of Raycast's terms.
- Extensions that call macOS-only APIs (AppleScript, `open -a`, Keychain) fail. Sextant
  shows a compatibility badge, measured by running each extension's own commands in CI.
- Node.js is a dependency of the extension feature only. The .deb recommends it rather
  than requiring it.

The License section explains why GPLv3 matters here.

## AI

Following the approach of the author's CAD Studio app:
- Sextant runs the user's installed CLI and streams its output: `claude -p
  --output-format stream-json`, `codex exec`, `gemini -p` and others. One row of the table
  in `src/ai/tools.rs` holds a tool's program, label, argument template, output format and
  default model. The CLI uses the login it already has.
- A question must not change files or start tools. It runs in a new empty folder (mode
  0700, under `$XDG_RUNTIME_DIR`), and each tool gets the flags that its own documentation
  says turn tools, MCP servers and saved state off (`docs/ASK-AI.md` lists them).
  Where the documentation does not settle that, the tool is not in the table. Gemini gets a
  deny-everything admin policy file written into that folder for each question, and never
  `--approval-mode plan`, which headless switches to auto-approve. The question goes by
  standard input, or for Grok a file in the folder, where the tool documents it; only
  Claude and a written command with `{prompt}` take it as an argument.
- One reader serves every tool's output: chunks, lossy UTF-8, terminal escapes removed,
  a bounded queue, 256 KB of answer at most. Each tool is its own process group; the group
  gets SIGTERM, half a second, then SIGKILL, on every exit path including quit, and
  only groups Sextant started are signaled.
- Local models: Ollama's HTTP API on `127.0.0.1:11434` through a small loopback-only HTTP
  client (no proxy, no redirects, a limit on silence between parts, let go within 0.1 s of
  a dismissal), streamed. Models Ollama runs in its cloud are never listed.
- "Another command": a user-written template run directly, never through a shell.
- It finds them on `PATH` and in the usual install locations. **Settings > AI** chooses
  the provider and executable path, with a **Check** button that runs a version and
  auth probe.
- An API key can be entered instead ("Your own API key": an OpenAI-compatible or Anthropic
  address, a model and a key). The key is stored in the Secret Service keyring, saved for
  one host so a changed address never receives an old key, and used for direct HTTPS calls
  (`http://` only for this computer, no redirects). Automatic never picks it. Sextant never
  runs the keyring's unlock prompt: a locked keyring is a one-line message.
- Entry points: Tab on a query to "Ask AI", an `?` prefix, and AI actions on a selected
  item (summarize a file, explain clipboard text).
- AI is never run on a keystroke without the user asking.
- What is looked up again: the tools on `PATH` and Ollama's models, at start, when the AI
  tool setting changes, and on show when the last look is a minute old.

## Settings

A libcosmic window (`cosmic-ext-sextant settings`, also the "Sextant Settings" action) in
its own process. Settings are a cosmic-config entry (`Config` in `src/config.rs`, version 1,
under the app id). The window writes it; the service watches it and applies each change
without a restart. One page, four sections:
- AI: tool (Automatic, each installed tool, Off), model (kept per tool; blank is the
  tool's default),
  Check, which runs `<tool> --version` with a 5 s limit.
- Clipboard: record copies on or off (history stays searchable while off), keep for
  1, 7, 30, 90 days or forever (pinned entries are always kept), Clear history (pinned
  stay), sent to the service as `clear-clipboard` on the control socket.
- Results: a switch per provider (Windows, Files, Answers, Actions and COSMIC Settings
  pages, Web, Clipboard, Ask AI). Apps cannot be switched off.
- Super key: the same take and give-back as the actions; shows why when the shortcuts file
  is one Sextant won't edit.

Not built yet: shortcut and window size, result order, excluded folders and apps, quick
keys, a web engine choice, API keys.

## Packaging

- **.deb** first, built with the same `cargo-deb` setup as cosmic-previewer.
- **Super key**: on first run Sextant offers to take over Super by setting the `Launcher`
  system action: a notification, and an action row on the first openings, undone with Ctrl+Z.
  It never changes it silently. Settings has the
  same switch. Turning it off restores the value it replaced.
- **COSMIC Store (cosmic-flatpak)**: a launcher needs to start host apps and list host
  desktop entries. Inside Flatpak that means `flatpak-spawn --host` through
  `--talk-name=org.freedesktop.Flatpak`, which is a full sandbox escape. Reviewers may
  refuse it, as they questioned `host:ro` on cosmic-previewer. The store listing waits
  until the .deb is stable. Then we ask the cosmic-flatpak maintainers before building it.
- License: GPLv3. That lets Sextant study and, where useful, adapt Vicinae's GPLv3
  extension shim.

## Testing

- **Speed (gate)**: a test in vdesk (headless sway with a virtual keyboard) runs the service,
  shows the window 20 times, and types a 16-character query. It reads show-to-first-frame
  and key-to-redraw from a `WAYLAND_DEBUG` trace, as the spike did. It fails above
  50 ms (show, p95) or 25 ms (key, p95; one frame plus slack under headless sway). It runs
  with a realistic dataset: 200 apps with icons, 50 windows, and a 1-million-file index.
- **Providers**: unit tests with fixed inputs and hand-written expected outputs: math,
  units, currency with frozen rates, time zones (including date changes across midnight),
  ranking order.
- **On real COSMIC**: cosmic-comp can't run nested, so the Super-key path, layer-surface
  focus and clipboard data control are checked by the maintainer on a real desktop, from a checklist.
  The service logs every show's latency with a timestamp, so those checks have numbers too.

## Decisions

- AI one-shot answers are in the first release; the chat view is in the second.
- Contacts, calendar and mail are in the first release, through Evolution Data Server
  and online accounts, with Google as the first account type.
- Sextant offers to take over Super on first run.

## Open questions

- Whether GOA's maintainers object to a non-GNOME app using its Google token for Gmail
  and Drive API search (see Accounts). Ask them before release.

## Sources

macOS 26 Mac User Guide, `https://support.apple.com/guide/mac-help/<id>/26/mac/26`:
- `mchlp1008`: Search for anything with Spotlight
- `mchl4953dfeb`: Take actions and shortcuts in Spotlight
- `mchldd6ba066`: Calculations and conversions in Spotlight
- `mchl40d5b86b`: Search your Clipboard history
- `mchl4d69efd3`: Narrow your search results
- `mchl1bb43b84`: Prevent searches in specific folders or disks
- `mchl3e00eae9`: Select result categories

iMac Essentials, Spotlight on your Mac (macOS Tahoe 26):
https://support.apple.com/guide/imac/apd10f8d1038/2025/mac/26
