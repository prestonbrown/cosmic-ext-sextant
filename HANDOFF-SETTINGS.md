# Settings handoff (branch m7-settings)

## Built
- `src/config.rs`: `Config` (cosmic-config, version 1, app id `io.github.prestonbrown.cosmic-ext-sextant`):
  `ai_tool` (Auto/Claude/Codex/Gemini/Off), `ai_model`, `clipboard_enabled`, `clipboard_keep_days`
  (0 = forever), `providers_off`. No web engine field: web.rs has no engine choice to set.
- Service (`src/app.rs`): subscribes to the config (`core().watch_config`) and `apply_config`s each
  change: AI tool via a shared `ai::Tool` slot the Ask row reads (hidden when none), model passed to
  `ai::ask`, `Engine::set_disabled`, `Controls::set_retention` / `set_recording`. Files search and
  slow answers also honor the switches. `clear-clipboard` on the control socket clears history, pinned kept.
- Clipboard: `Store::set_max_age`, `Cmd::Retention { max_age_ms }`, `Cmd::Recording(bool)`; the watcher
  drops selections while recording is off.
- `src/settings.rs`: `cosmic-ext-sextant settings` window (AI, Clipboard, Results, Super key).
- Action row "Sextant Settings" (keywords settings, preferences, sextant) spawns `current_exe settings`.
- "Settings pages" has no provider of its own (they are part of Actions), so one switch covers both.
- Docs: README Settings section, DESIGN.md Settings, COSMIC-CHECKLIST item.

## How to verify
`cargo test --release` -> `test result: ok. 148 passed; 0 failed; 1 ignored`.
vdesk run (fresh scratch HOME/XDG dirs, SEXTANT_NO_IMPORT/NO_START, fake `claude` script on PATH):
`vdesk run env <ENV> target/release/cosmic-ext-sextant serve`, then `... settings`, `... show`.
Keyboard drove the window (vdesk has no pointer delivery; the dropdowns are not Tab-focusable, so
AI Off and 7 days were written as cosmic-config files, `ai_tool` = `Off`, `clipboard_keep_days` = `7`,
exactly what the window writes; the service log printed `settings changed` for each).

## Mutation checks (both went red, then restored)
1. `max_age.is_none_or(..)` -> `is_some_and(..)` in `Store::prune`: `a_shorter_retention_prunes_at_once_and_none_keeps_everything` failed.
2. Engine filter `!self.disabled.contains(..)` -> `self.disabled.contains(..)`: `a_disabled_provider_is_skipped_everywhere_and_comes_back_when_enabled` failed.

## Screenshots (scratchpad /tmp/claude-1000/s/108374478813/scratchpad)
Run 1 (s1-s6PQ): settings1.png (defaults), settings2.png (Files off, AI Off, 7 days),
launcher-files-off.png and launcher-ask-off.png (only the web row), controls with the same
queries and settings reset: launcher-files-on-control.png, launcher-ask-on-control.png.
Run 2 (s2-MlYs): check.png (Check -> `claude: fake-claude 9.9.9`), clip-recording-off.png (a copy made
while off is absent, older ones listed), settings-cleared.png + clip-cleared.png (Clear history, list empty),
launcher-settings-row.png and after-open.png (Enter on Sextant Settings opened a second settings window).
Config on disk: `<scratch>/cfg/cosmic/io.github.prestonbrown.cosmic-ext-sextant/v1/{providers_off,ai_tool,clipboard_keep_days,clipboard_enabled}`.

## Left / risks
- Each Enter on "Sextant Settings" opens another window (no single-instance guard).
- Dropdowns were not exercised with a pointer (vdesk cannot); checklist item covers it on the real desktop.
- Super key switch UI not driven in vdesk (superkey logic has its own tests).
- No API keys, excluded folders, shortcut or window size settings (DESIGN.md lists them as not built).
