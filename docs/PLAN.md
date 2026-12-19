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
previewer's own global shortcut; Ctrl + 2 and `kind:file`. Left: mounted volumes, an on-disk index for instant start,
recent files on the empty query, drag out.

**M4: clipboard history.** Sextant's own: it watches the clipboard through data control and
keeps its own store, so no separate clipboard manager is needed. It must be good enough for
Preston to uninstall `cosmic-ext-applet-clipboard-manager` (Flatpak), including a one-time
import of that applet's saved history. Retention, password-manager exclusion, Ctrl-4,
paste into the focused window.
Done. On real COSMIC the watcher uses `ext_data_control_v1`.

**M5: accounts.** EDS contacts, calendar, tasks; GOA Google Drive name mirror; Gmail live
search; browser handoff rows.
Done: EDS contacts and calendar, the `gmail`, `drive` and `cal` handoff rows. Left: tasks
(EDS task lists are skipped), the Drive name mirror and Gmail live search, which wait on
whether they may use the GOA Google token.

**M6: Ask AI.** CLI discovery, Settings > AI with Check, one-shot streaming answer in the
preview pane. Measured on this machine (Claude Code 2.1.352): `claude -p` with
`--setting-sources ""` (the user's hooks and plugins stay out of launcher questions),
`--tools ""`, `--strict-mcp-config`, `--no-session-persistence`, a launcher system prompt
and stream-json answers "capital of France?" with "Paris" in 1.5 s end to end on Haiku
(2.4 s on Sonnet; 8.3 s with the default model and stdin left open, which the CLI waits
3 s on). `--bare` is out: it skips OAuth, so a subscription login stops working. Haiku is
the default; settings override the tool and model. Codex (`codex exec`) and Gemini
(`gemini -p`) are built from their documented flags and are untested here: neither is
installed. The row "Ask Claude" sits above the web row; Enter streams the answer into a
panel under the field, Enter again copies it, Escape goes back to the list.
Done.

**M7: settings window, first-run Super offer, .deb.**
Done. The 0.1.0 .deb is installed on thelio; docs/COSMIC-CHECKLIST.md is the open test pass.

## Speed gate record

With files, the web row, Ask AI and slow answers in (def07a5), the gate types app names,
`12*34` and `9^9^9`, while the real home (360k entries) is being indexed:

| Run (01:39–01:41, Dec 18) | Load | Show p95 / max | Key p95 / max | Result |
|---|---|---|---|---|
| 1 | 14 | 6.5 / 276 ms | 190 / 339 ms | fail |
| 2 | 12 | 3.0 / 7.3 ms | 8.9 / 14 ms | pass |
| 3 | 8.5 | 4.4 / 7.4 ms | 9.0 / 14 ms | pass |
| 4 | 8.4 | 6.7 / 57 ms | 13.9 / 96 ms | pass |
| 5 | 9.4 | 5.9 / 8.3 ms | 9.5 / 14 ms | pass |

Run 1's burst is unexplained: it came under heavier load from other sessions, and runs
at load 50–70 an hour earlier failed the same way with an empty home (no file rows), so
load is the likely cause, not proven. Run 4's single outliers came 5 s after indexing
finished. The key clock starts when the app dispatches the key, not when it arrives
(review finding 6, open), so a stall before dispatch is not counted.

Preview pane (branch `preview`, Dec 18), base 8cb72c1 against the pane build, run
back to back. Show is unchanged; key p95 rises by about 7 ms:

| Load | Base key p95 / max | Pane key p95 / max | Pane show p95 |
|---|---|---|---|
| 2.5 | 13.0 / 15.0 ms | 20.1 / 21.8 ms | 4.5 ms |
| 2.0 | 13.5 / 14.3 ms | 20.9 / 28.3 ms | 4.0 ms |
| 15–18 | 12.6 / 14.9 ms | 21.6 / 29.2 ms | n/a |

The cost was the panel's two full-size rounded fills (hairline and background). The
renderer redraws only damaged regions, but tiny-skia rasterizes a filled shape over its
whole area and masks the result, so every damaged region redrew about 900 × 535 px twice.
A keystroke damages 10 to 30 regions (rows, the pane's icon and text, the divider, and the
bottom edge when the height changes), and the wider panel made each pass 18 % larger.
Drawing the panel from corner blocks, 1 px edges and full-width 48 px bands
(`layout::panel_pieces`) keeps the look pixel for pixel and costs each region only the
bands it touches. Back to back, A B C order:

| Load | Base key p95 | Pane key p95 | Pane, banded panel, key p95 | Main-thread CPU, 52 keys (base / pane / banded) |
|---|---|---|---|---|
| 1–5 (instrumented) | 13–14 ms | 20–27 ms | 10–11 ms | medians 1044 / 921 / 641 ms |
| 35–55 | 21.8–24.4 ms | 24.8–36.0 ms | 20.7–22.3 ms | 1152–1422 / 1317–1787 / 1078–1121 ms |
| 49–60 | 20.0–28.9 ms | 25.9–30.0 ms | 21.6–22.0 ms | 918–1265 / 1513–1757 / 1114–1321 ms |

In the instrumented runs, the slowest key frame's draw (p95) went from 16–18 ms to
8.1–8.6 ms; drawing no panel fill at all gives 4.9–6.0 ms, the floor for this layout.

The merged branch (pane, review fixes and banded panel) against base, `tools/speed-gate.sh`
back to back: key p95 12.3 ms (load 63) and 12.6 ms (load 40) against base 16.0 ms
(load 51); show p95 6–7 ms. One run of each failed in a load burst (search itself took
49 ms), so the gate still reads high load, not the change.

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
- A math query puts the answer row first; `firefox` never produces an answer row.
- A result arriving late never moves the selected row.

Speed gate (vdesk): show p95 ≤ 50 ms over 20 shows; key-to-redraw p95 ≤ 25 ms over 32 keys.
