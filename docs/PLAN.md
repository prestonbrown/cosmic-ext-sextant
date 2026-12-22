# Sextant implementation plan (first release)

Builds the first release described in `DESIGN.md`. Each milestone ends with its tests
green and the speed gate passing. Milestones land in order; nothing is merged that makes
the gate slower without a recorded reason.

## Crate choices

| Need | Crate | Why |
|---|---|---|
| UI | `libcosmic` (git, no default features; `winit`, `wayland`, `tokio`, `multi-window`, `a11y`) | Software renderer only; the spike measured it |
| Math, units, currency | `fend-core` 1.x (MIT) | Measured: every test query right, ~100 µs each, rejects non-math cleanly. numbat was 10x slower and misparsed `5 miles in km` and `340K in F` |
| Time zones | `chrono` + `chrono-tz`, own parser | Neither calculator handles "3pm PST in London" |
| Fuzzy matching | `nucleo-matcher` | Fast, allocation-free scoring; used by Helix |
| Desktop entries | `freedesktop-desktop-entry` | Same crate pop-launcher uses |
| Windows | `cosmic-client-toolkit` toplevel info and manager | cosmic-comp provides `zcosmic_toplevel_*_v1` |
| Clipboard | `wayland-protocols` `ext_data_control_v1` (fallback `zwlr_data_control_v1`) | Both present in cosmic-comp |
| D-Bus (EDS, GOA) | `zbus` 5 | Already in the libcosmic tree |
| Filename index | `fst` | Compact, memory-mapped, fast prefix and fuzzy search |
| Settings | `cosmic-config` | COSMIC's own config store |

## Layout

```
src/
  main.rs            CLI: serve | toggle | show | hide | settings
  ipc.rs             socket path, client, server subscription; lines "show <µs>", "hide", "toggle <µs>"
  app.rs             libcosmic Application: surface lifecycle, view, keys
  view/              result list (virtualized), preview pane, mode chips
  engine/
    query.rs         Query { text, mode, scope, generation }
    rank.rs          scoring: match quality + frecency
    frecency.rs      on-disk pick history
  providers/
    mod.rs           Provider trait, registry, budgets
    apps.rs  windows.rs  calc.rs  time.rs  files.rs  clipboard.rs
    actions.rs  settings_pages.rs  web.rs  quickkeys.rs
    eds.rs  goa.rs  gmail.rs  drive.rs
  ai.rs              CLI discovery and one-shot runs
  config.rs
tools/
  speed-gate.sh      vdesk run; exits non-zero over budget
  speed-parse.py     WAYLAND_DEBUG trace → show and key latencies
```

## Interfaces

```rust
pub struct Query { pub text: String, pub mode: Mode, pub scope: Option<ProviderId>, pub generation: u64 }
pub enum Mode { All, Apps, Files, Actions, Clipboard }

pub struct Item {
    pub provider: ProviderId,
    pub key: ItemKey,              // stable identity for frecency and selection
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Icon,                // pre-decoded pixels or a named icon resolved once
    pub score: Score,              // provider's match score; rank.rs adds frecency
    pub kind: Kind,                // App, Window, File, Answer, Action, Clip, Contact, Event, Mail, Web
}

pub trait Provider: Send + Sync {
    fn id(&self) -> ProviderId;
    fn modes(&self) -> &'static [Mode];
    /// Must return within 1 ms; measured in tests.
    fn query_now(&self, q: &Query) -> Vec<Item>;
    /// Streams later results tagged with q.generation; the engine drops stale ones.
    fn query_later(&self, _q: &Query, _tx: &ResultSender) {}
    fn activate(&self, item: &Item, how: Activation) -> Task<Message>;
    fn preview(&self, _item: &Item) -> Option<Preview> { None }
}
pub enum Activation { Primary, Secondary /* Ctrl-Enter */, Copy /* Ctrl-C */ }
```

## Milestones

**M0: skeleton and speed gate.** The spike's service, made real: `serve`, `toggle`, the
socket, the surface, focus on first frame, Escape hides. `tools/speed-gate.sh` runs in
vdesk and fails over budget. The gate's dataset grows with each milestone.

**M1: apps, calculator, units, currency, time.** Ranking with frecency. Enter launches or
copies. Currency rates come from the ECB daily feed, cached, with the rate date shown.

Known gap from M1: a show in the first ~0.5 s after the service starts waits for
libcosmic's icon-theme cache to build (measured 373 ms). Warm shows take 4–8 ms.

**M2: windows, actions, quick keys, settings pages, web fallback, Ctrl + 1..4 modes, Up-arrow
history, `kind:` and `/type` filters, Tab scoping.**
Done except Tab scoping and quick keys.

**M3: files.** Done: own in-memory index of home (gitignore-aware), plocate until the first
scan ends, worker-thread search, the folder shown under each row, Ctrl + Enter opens the
folder, Alt + Space (or the key the previewer's quick preview is bound to) previews in
cosmic-ext-previewer over D-Bus `ShowFile` and closes Sextant, with the file's thumbnail in the
pane (only when the previewer is installed); `cosmic-ext-sextant preview` does the same for the
previewer's own global shortcut; Ctrl + 2 and `kind:file`. Recent files on the empty query (from `recently-used.xbel`) are done. Left: mounted volumes,
an on-disk index for instant start, drag out.

**M4: clipboard history.** Sextant's own: it watches the clipboard through data control and
keeps its own store, so no separate clipboard manager is needed. It must be good enough to replace
the `cosmic-ext-applet-clipboard-manager` applet (Flatpak), including a one-time
import of that applet's saved history. Retention, password-manager exclusion, Ctrl-4,
paste into the focused window.
Done. On real COSMIC the watcher uses `ext_data_control_v1`.

**M5: accounts.** EDS contacts, calendar, tasks; GOA Google Drive name mirror; Gmail live
search; browser handoff rows.
Done: EDS contacts and calendar, the `gmail`, `drive` and `cal` handoff rows. Left: tasks
(EDS task lists are skipped), the Drive name mirror and Gmail live search, which wait on
whether they may use the GOA Google token.

**M6: Ask AI.** CLI discovery, Settings > AI with Check, one-shot streaming answer in the
preview pane. Measured with Claude Code 2.1.352: `claude -p` with
`--setting-sources ""` (the user's hooks and plugins stay out of launcher questions),
`--tools ""`, `--strict-mcp-config`, `--no-session-persistence`, a launcher system prompt
and stream-json answers "capital of France?" with "Paris" in 1.5 s end to end on Haiku
(2.4 s on Sonnet; 8.3 s with the default model and stdin left open, which the CLI waits
3 s on). `--bare` is out: it skips OAuth, so a subscription login stops working. Haiku is
the default; settings override the tool and model. Codex (`codex exec`) and Gemini
(`gemini -p`) are built from their documented flags and are untested: neither was
installed when this was written (the table of tools, Ollama and the written command are in
the "More AI tools" item below). The row "Ask Claude" sits above the web row; Enter streams the answer into a
panel under the field, Enter again copies it, Escape goes back to the list.
Done.

**More AI tools.**
`src/ai/tools.rs` holds one table row per tool (Claude, Codex, Gemini, Grok, Qwen Code,
GitHub Copilot, Mistral Vibe); `src/ai/ollama.rs` lists and streams local models;
`src/ai/custom.rs` runs a user-written command. `tools/ai-check.sh` drives all three in
vdesk with stand-in programs and a fake Ollama. Only `claude` was ever run against its real
service; the other tools' flags come from their official documentation and are untested
against the programs. Done.

**Ask AI through an API.**
`src/ai/api.rs` (OpenAI-compatible and Anthropic streaming over `ureq`, one-line errors),
`src/ai/keyring.rs` (Secret Service over zbus; keys are per host). Settings > AI > "Your own
API key". Unit tests use a fake HTTP server and a private D-Bus bus with its own
`gnome-keyring-daemon` (`src/ai/private_bus.rs`); `tools/api-check.sh` drives the whole thing
in vdesk. Never run against a real provider or the real keyring: see the COSMIC checklist.
Done.

**Open with.**
Ctrl + Shift + O on a file row: `src/open_with.rs` asks `gio` for the registered apps on a worker, and the apps provider lists them.
Done.

**M7: settings window, first-run Super offer, .deb.**
Done. docs/COSMIC-CHECKLIST.md lists the checks that need a real COSMIC session.

## Speed gate record

`tools/speed-gate.sh` types app names, `12*34` and `9^9^9` in a headless desktop. Budgets:
show p95 <= 50 ms, key-to-redraw p95 <= 25 ms. At a load under 5, with the 0.5.0 build:

| Run | Load | Show p95 / max | Key p95 / max |
|---|---|---|---|
| 1 | 1.8 | 4.1 / 8.4 ms | 11.2 / 32 ms |
| 2 | 4.2 | 3.9 / 9.6 ms | 10.5 / 15 ms |

With "Open with…" and the pane's minimum height raised from 340 to 384 px:

| Run | Load | Show p95 / max | Key p95 / max |
|---|---|---|---|
| 1 | 17.6 | 4.5 / 9.4 ms | 10.2 / 13.9 ms |
| 2 | 12.4 | 5.0 / 8.8 ms | 10.4 / 13.3 ms |

The gate reads high machine load as slowness: runs at load 15 and above can fail with
nothing changed. The key clock starts when the app dispatches the key, not when it arrives,
so a stall before dispatch is not counted.

Why the panel is drawn in pieces: the renderer redraws only damaged regions, but tiny-skia
rasterizes a filled shape over its whole area and masks the result. With one full-size
rounded fill for the hairline and one for the background, every damaged region redrew about
900 x 535 px twice, and a keystroke damages 10 to 30 regions. Drawing the panel from corner
blocks, 1 px edges and full-width 48 px bands (`layout::panel_pieces`) looks the same and
costs each region only the bands it touches. Key p95 with the full fills was 20-27 ms
against 10-11 ms with the bands, at the same low load; with no panel fill at all the slowest
key frame's draw is 4.9-6.0 ms, the floor for this layout.

## Test cases (hand-written expected values)

Calculator, through `providers::calc` (fend-core with fixed rates):

| Input | Expected top answer |
|---|---|
| `(17.5*3)^2/7` | `393.75` |
| `15% of 85` | `12.75` |
| `5 miles in km` | `8.04672 km` |
| `32 ft to meters` | `9.7536 meters` |
| `340K in F` | `152.33 °F` |
| `100 usd to eur` with USD→EUR 0.9 | `90 EUR` (formatting checked in the test) |
| `firef` | no answer |
| `2 +` | no answer, no error row |

Time, through `providers::time` with a fixed "now" of 2026-12-17 22:00 America/New_York:

| Input | Expected |
|---|---|
| `time in paris` | 04:00, Friday December 18 |
| `3pm pst in london` | 23:00, Thursday December 17 (same day: 15:00 PST = 23:00 GMT) |
| `9am tokyo in new york` | 19:00, Thursday December 17 (09:00 JST Dec 18 → 19:00 EST Dec 17) |
| `japan local time` | 12:00, Friday December 18 |

Ranking:
- `fire` puts Firefox above Fire-something apps picked never, once Firefox has been picked.
- `firefix`, `fireffox` and `fierfox` find Firefox; `fix` for Fox, `direfox` and `firrfix` find
  nothing. A typo match stays below a strict one of any kind (an app by typo below a file
  as typed) however often it was picked.
- A math query puts the answer row first; `firefox` never produces an answer row.
- A result arriving late never moves the selected row.

Speed gate (vdesk): show p95 ≤ 50 ms over 20 shows; key-to-redraw p95 ≤ 25 ms over 32 keys.
