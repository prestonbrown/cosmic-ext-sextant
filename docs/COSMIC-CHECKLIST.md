# Checks only real COSMIC can run

vdesk (headless sway) has no COSMIC protocols, so these need Preston's desktop.
Start with `target/release/cosmic-ext-sextant toggle` from a terminal; Escape closes it.
The service logs to `$XDG_RUNTIME_DIR/cosmic-ext-sextant.log`, each show with its latency.

- [ ] **Show and focus**: the launcher appears centered on the active monitor, typing goes
      straight into it, Escape closes it.
- [ ] **Speed**: open and close it ten times; `grep 'first frame' $XDG_RUNTIME_DIR/cosmic-ext-sextant.log`
      should show every show under 50 ms.
- [ ] **Theme**: font size, colors and corner radius match COSMIC's own launcher.
- [ ] **Windows**: open a few windows, type part of a title (e.g. a Firefox tab's title):
      the window is listed with its app's icon, and Enter raises it, on another workspace too.
- [ ] **Apps**: "fire" → Firefox first; Enter launches it.
- [ ] **Answers**: "5 miles in km", "100 usd to eur", "3pm pst in london"; Enter copies, paste
      elsewhere to confirm.
- [ ] **Actions**: "dark" → Toggle Dark Mode flips the theme; "dnd" → Do Not Disturb toggles
      (the notification applet shows it); "restart" shows COSMIC's confirmation (cancel it).
- [ ] **Settings pages**: "bluetooth" → Bluetooth Settings opens Settings at that page.
- [ ] **Super key**: (once M7 adds it) Sextant offers to take over Super; afterwards Super opens it.
