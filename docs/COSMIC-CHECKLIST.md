# Checks only real COSMIC can run

vdesk (headless sway) has no COSMIC protocols, so these need a real COSMIC desktop.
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
      still opens COSMIC Launcher" (Enter on it types "super" into the search). Search "super", Enter on "Use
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
      Alt + Space: the previewer opens on it and Sextant closes. Press it again: the preview
      closes. With an app row selected the key does nothing, Sextant stays open and the
      clipboard is unchanged. With Sextant closed and a file selected in Files, the key
      previews that file. Then move the shortcut in Settings and reopen Sextant (no
      restart): the pane hint shows the new key.
- [ ] **Open with**: select a PDF and press Ctrl + Shift + O: the apps for PDFs are listed, the default
      first. Enter opens the file in the chosen app and Sextant closes. Do the same with a
      Flatpak app, a terminal app (type its name) and a folder. Escape goes back to the search.
- [ ] **Ask AI through an API**: in Settings choose "Your own API key", pick OpenAI-compatible
      or Anthropic, enter the provider's address, a model and a real key, press Enter in the
      Key box. The line under it says the key is saved; Seahorse ("Passwords and Keys") shows
      one item "Sextant: API key for Ask AI". Ask a question: the answer streams in. Lock the
      keyring and ask again: "The keyring is locked. Unlock it, then try again." Check sends a
      test question and reports it. Change the address: the line says no key is saved for the
      new address.
- [ ] **Super key question**: with Super still on COSMIC's launcher, start the service so the
      card appears. (a) Click the card: Settings opens and Super is unchanged. Close Settings
      without choosing, restart the service: the card is posted again. (b) Dismiss the card
      with its X: restarting the service never asks again. (c) Let the card go away
      unanswered at three service starts: the fourth start posts nothing. In every case the
      Settings switch and the "super" search row still work, and changing the switch while
      the card is up closes it.
- [ ] **Frosted theme**: turn on frosted (blurred) system interface in Appearance and open
      Sextant over a busy window. Only the rounded panel shows the frosted background; the
      shadow fades into the desktop with no blurred rectangle or straight edge around it.
      Type until the panel shrinks and grows again: the blur follows the panel.
