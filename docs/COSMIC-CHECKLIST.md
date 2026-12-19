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
- [ ] **Files**: about 5 s after the service starts the log says `indexed N files and folders`.
      Type part of a document's name: it is listed with its folder; Enter opens it, Ctrl + Enter
      opens its folder, Alt + Space previews it
      (with cosmic-ext-previewer installed; the pane lists the key). Ctrl + 2 shows only files.
- [ ] **Web**: "gh libcosmic" → Search GitHub; Enter opens the browser at the results.
- [ ] **History**: run a search, reopen, press Up: the last search comes back.
- [ ] **Rapid Super**: tap the launcher key quickly many times; it never crashes or sticks.
- [ ] **Super question**: delete `~/.local/state/cosmic-ext-sextant/super-key-asked`, restart
      the service: about 10 s later a notification asks "Open Sextant with Super?". **Use Super**
      makes Super open Sextant; the question never comes back.
- [ ] **Uninstall fallback**: with Super on Sextant, run `sudo apt remove cosmic-ext-sextant`:
      Super opens COSMIC Launcher. Reinstall: Super opens Sextant again.
- [ ] **Super key**: open Sextant with nothing typed: the first five opens show a hint, "Super
      still opens COSMIC Launcher" (Enter on it does nothing). Search "super", Enter on "Use
      Sextant for the Super Key", then press Super: Sextant opens. Search "super" → "Give the
      Super Key Back" restores COSMIC Launcher. Your other shortcut overrides (Ghostty, Faro)
      must be unchanged in `~/.config/cosmic/com.system76.CosmicSettings.Shortcuts/v1/system_actions`.
- [ ] **Clipboard history**: the first time the new service starts, it imports the clipboard
      applet's history once (the log says how many entries). Copy a few things, then Ctrl + 4:
      newest first; Enter puts an older one back (paste it somewhere); Ctrl + D forgets one;
      Ctrl + Shift + P pins. Copy a password from your password manager: it must not appear. When this
      all works, the applet can be uninstalled (`flatpak uninstall
      io.github.cosmic_utils.cosmic-ext-applet-clipboard-manager`).
- [ ] **Contacts and calendar**: with your Google account in GNOME Online Accounts
      (`gnome-online-accounts-gtk`) and Evolution Data Server synced, type part of a
      contact's name: the person appears below apps, with their email; Enter copies it. Type
      a word from an upcoming meeting: it appears with day, time and place. `kind:people`
      and `kind:event` narrow to each. `gmail <words>`, `drive <words>` and `cal <words>`
      open those searches in the browser. While the account needs a new sign-in, opening Sextant shows
      "Contacts and calendar can't sync" at the top; Enter opens Online Accounts.
- [ ] **Ask AI**: "/ask what is a sextant" → Enter streams Claude's answer; Enter copies it.
- [ ] **Settings**: search "sextant settings", Enter: a window titled Sextant Settings opens.
      With it open, switch Files off: a file name no longer lists. Set AI to Off: no Ask row.
      Set Keep for to 7 days, switch Record copies off and copy something: it is not listed.
      Clear history empties the clipboard list but keeps pinned entries. The Super key switch
      matches "search super" (on after "Use Sextant for the Super Key"). The window follows
      COSMIC's theme and its dropdowns open with the mouse.
- [ ] **Preview key**: with cosmic-ext-previewer's Alt+Space shortcut installed
      (`cosmic-ext-previewer --install-shortcut`), select a file in Sextant and press
      Alt + Space. COSMIC takes the key, the previewer runs `cosmic-ext-sextant preview`, and
      that exits 0: the previewer opens on the file and Sextant closes. Open Sextant, select
      a file, and press the key again after the previewer is closed: it opens once more. With
      an app row selected the key does nothing and Sextant stays open; Sextant's search field
      never types a space. Without the shortcut installed, Sextant handles the key itself.
      Then move the shortcut in Settings and reopen Sextant (no restart): the pane hint shows
      the new key. With the previewer installed but not running, the log says `ShowFile sent`
      and exactly one window opens. Check that the previewer's `--quick-preview` does not
      send Ctrl+C into Sextant's field while Sextant has focus.
