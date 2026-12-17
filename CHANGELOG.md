# Changelog

## v0.3.1

- **Cross-launcher (`viper.exe` & `viper.asi` inside VODKA / VIctory / Darner / Scarlett / external launchers) multi-root library discovery**:
  - All three relative libraries (`mods\viper-vicefy\stations\`, `mods\viper-vicefy\music\`, and `mods\viper-vicefy\chase\`) now automatically discover user tracks, station subfolders, playlists, and `stream.txt` files across the process executable directory, runtime command-line game directory, VIper Launcher's saved game directory (`.viper-update-state.toml` / launcher configs), `%VIPER_HOME%` / `%LOCALAPPDATA%\VIper`, `%VIPER_MODS_DIR%`, and the current working directory.
  - Explicit absolute paths are always honored directly without rewriting; relative paths prioritize the first root with audio/playlists/streams, then the first root with station subfolders, then the first existing folder, and finally a writable default (falling back to `%LOCALAPPDATA%\VIper` if the runtime folder is read-only), logging the resolved path and all searched roots.
  - Chase soundtrack also recognizes `1star\`–`6star\` heat-tier subfolders alongside `low\`/`mid\`/`high\` and `heat1\`–`heat6\`.

## v0.3.0

- **Multi-Station Custom Radio Deck**: every subfolder inside `mods/viper-vicefy/stations/<Station Name>/`
  (and legacy subfolders inside `mods/viper-vicefy/music/<Station Name>/`) automatically becomes a
  custom radio station (up to 64 stations), recursively scanning **MP3, WAV, FLAC, OGG, and M4A**
  audio files via a new lock-free Windows Media Foundation + `waveOut` PCM engine (with automatic
  MCI fallback).
- **Live Continuous Station Clocks ("Real-Time Radio")**: each custom station advances continuously
  on a virtual broadcast clock so tuning back picks up mid-track just like live radio (toggleable
  with **Live Radio Clock** in the menu and launcher settings).
- **True Shuffle-Without-Repeats & Custom Station Hotkeys**: Fisher-Yates shuffled playlists per
  station cycle through every track before repeating, with instant skip (`Num 8`) and bindable
  `vicefy_next_station` / `vicefy_prev_station` actions.
- **Clean Vanilla Car Radio Override**: tuning a custom station inside a vehicle mutes vanilla car
  radio stations automatically (zero double music) and restores them immediately on switch, pause,
  or unload.
- **Spatial 3D Car Stereo & Door/Window Muffling**: stepping out of your vehicle with custom radio
  running smoothly applies live 3D distance fade (`0–25 m`), equal-power stereo panning relative to
  the camera, and real-time 1-pole low-pass cabin muffling that opens up as vehicle doors open
  (with **3D Car Stereo & Muffling** and **Keep Car Radio On After Exit** toggles).
- **Playlists & Live Stream URLs**: supports `.m3u`, `.m3u8`, `.pls`, and `stream.txt` direct
  `http://` / `https://` internet radio or media-server streams inside any station folder, with
  automatic reconnect backoff and graceful fallback when offline.
- **Updated In-Game Menu & Launcher Settings UI**: new **Custom Radio Stations** menu page with
  searchable station track browser and a dedicated Custom Radio & 3D Car Stereo section in
  `viper_vicefy.ui.html`. Built on VIper `b871b44a`.

## v0.2.8

- **Fixed: double presses in mod menus.** With several mods installed, one tap of an arrow key,
  Enter, the D-pad or A / Cross could count twice (moving two rows, or selecting and then closing
  the menu). Built on VIper 08494111, which stops the controller copy that older mods needed from
  being read a second time; one updated mod with a menu fixes it for every mod menu.

## v0.2.7

- **New controller chord: View + D-pad down** (hold it, 600 ms) opens the mod menus, instead of L3 + R3, which also is the game's focus mode. Change it with `pad_menu_chord` under `[viper]` in this mod's settings (for example `"L3+R3"` for the old one), and `pad_menu_hold_ms` for the hold time. Every mod uses the same chord. Arrow keys and controller buttons count once in menus. New: `game_language` under `[viper]` runs the game in any of its 13 languages, Japanese included (VIper 3b3fe10f).

## v0.2.6

- **Controller menus work alongside every other mod**: **L3 + R3** opens the newest mod's "VIper Mods" picker even when older mods are installed, and while any mod menu is open the game gets no controller or menu-key input at all (B no longer punches, D-pad up no longer opens the phone) until you let go of the buttons. Native DualSense under every runtime, LARP included (VIper 707533a1).

## v0.2.5

- **Controller menus**: this mod's menu now works with a controller, a native DualSense included. Press **L3 + R3** to open it (with several mods, pick it in the "VIper Mods" list); the D-pad or left stick moves, A / Cross selects, B / Circle goes back, LB / RB change pages, and L3 + R3 closes it. `[viper] pad_menu = false` in its settings turns this off (VIper aa18256e).

## v0.2.4

- **Radio on foot now plays.** The game plays the radio on foot only through headphones, so
  Play said "Playing" while you heard nothing. Starting a radio station on foot now puts the
  game's headphones on for you, if one of them fits your character (take them off again in
  Phone Options). Without headphones the banner says why it is silent instead of "Playing".
- Equip / Toggle Headphones now tries every headphone item, not only the first 16.
- Num 8 is labelled for what it does: with your own music it skips to the next track, on the
  radio it goes to the next station. Choosing or skipping single radio songs is not possible
  yet: the game has no command for it that Vicefy can use so far.
- The log notes when Vicefy puts headphones on, and whether that worked.

## v0.2.3

- **Fix: no more crash when the menu opens.** The previous release was built on a VIper menu change (text that shrinks to fit) that made the game crash with a "device removed" error whenever this mod's menu opened. The menu is back to the VIper 0.2.24 one; your keys and settings are kept (VIper 8711262f).

## v0.2.2

- Built on VIper framework 9d713180: menu text that is too long now shrinks, then ends in "…".
- New default keys, plain number-pad keys: Play / Pause **Num 7** (was Alt+P), Next Track
  **Num 8** (was Alt+N). Keyboard and Mouse Settings uses Alt to switch shoulders and N for
  another action, so the old chords also did those. Keys still on the old defaults (which earlier
  versions wrote into the settings file) move once, in the same game; keys you set yourself stay.
  The menu and the settings page show the new keys.

## v0.2.1

- The store entry now describes every feature of the phone player and the chase soundtrack,
  with their keys. No change in the game.

## v0.2.0

Police Chase OST is now part of Vicefy, as the **Chase Soundtrack**.

- One menu with two sections, Phone Player and Chase Soundtrack, each with its own on/off
  switch. Phone options (headphones, banner, auto-pause) moved to a Phone Options page.
- Chase Soundtrack: your own MP3/WAV tracks play while you have a wanted level, picked from
  optional `low\` (1-2 stars), `mid\` (3) and `high\` (4+) subfolders, and fade out when you
  escape. Skip, test playback, track browser with search, volume, fade-out, shuffle and track
  notifications, as in Police Chase OST.
- One audio player for both: chase music pauses your phone music, which carries on where it
  stopped after the chase. Two tracks never play at once.
- Next Track (`Alt+N`) skips the chase track while chase music plays.
- Coming from Police Chase OST: on the first start its settings (`settings.toml` and
  `viper_police_chase_ost.toml`) and key bindings are carried over, and its music folder
  `mods\viper-police-chase-ost\tracks\` stays in use. No files are moved. New installs use
  `mods\viper-vicefy\chase\`. The menu shows which folder is in use.
- Key changes: Police Chase OST's own menu key (`F10`) is gone; its settings are in the Vicefy
  menu (the launcher assigns its key). Its optional actions are renamed and their bindings carried
  over: `toggle_chase_ost` -> `chase_toggle`, `next_track` -> `chase_next_track`, `volume_up` ->
  `chase_volume_up`, `volume_down` -> `chase_volume_down`, `reload_folder` ->
  `chase_reload_folder`. Vicefy's `Alt+P` / `Alt+N` are unchanged.
- New launcher settings page for both parts. It sends only the settings you change, so it never
  undoes what you set in the game.
- Fixed: Police Chase OST's on/off, shuffle, heat-tier and notification switches did nothing when
  selected in its menu.

## v0.1.0

- First release built from this repository (moved out of the VIper monorepo, where it was
  `mods/examples/vicefy`). Same behaviour as the store's v0.1.0.
