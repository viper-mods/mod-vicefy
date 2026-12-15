# Vicefy (Custom Radio, Phone Music & Chase Soundtrack)

A multi-station custom radio, 3D spatial car stereo, phone music player, and police chase soundtrack for GTA VI.

- **Custom Radio Stations**: drop subfolders into `mods\viper-vicefy\stations\<Station Name>\` (or
  subfolders under `mods\viper-vicefy\music\`) to create up to 64 custom radio stations. Recursively
  scans **MP3, WAV, FLAC, OGG, and M4A** tracks as well as `.m3u` / `.m3u8` / `.pls` playlists and
  `stream.txt` direct `http://` / `https://` streams. Includes **Live Radio Clock** (continuous
  real-time broadcast timing), **Fisher-Yates shuffle-without-repeats**, automatic vanilla car radio
  muting, and bindable `vicefy_next_station` / `vicefy_prev_station` keys.
- **3D Spatial Car Stereo & Muffling**: step out of your vehicle with custom radio running to hear
  smooth `0–25 m` distance rolloff, camera-relative stereo panning, and real-time door/window
  low-pass muffling (snapping cleanly back to full-range stereo when putting on headphones or
  getting back in).
- **Phone Player**: tune and favorite GTA VI's built-in radio stations (auto-equips headphones on
  foot), or play your own tracks from `mods\viper-vicefy\music\`. Now Playing banner, auto-pause in
  cutscenes and water, and an optional "require headphones on foot" mode. Keys: Play / Pause `Num 7`,
  Next `Num 8`.
- **Chase Soundtrack** (formerly Police Chase OST): your own chase music plays while you're wanted
  and fades out when you escape. Put tracks in `mods\viper-vicefy\chase\` (or keep using
  `mods\viper-police-chase-ost\tracks\`), optionally in `low\`, `mid\` and `high\` subfolders by
  wanted stars.

Both parts can be switched off on their own in the Vicefy menu or the launcher's settings page.

A [VIper](https://github.com/viper-community/viper) mod for GTA VI. Install it from the mod store
in the VIper launcher.

## Building

```sh
rustup target add x86_64-pc-windows-msvc
cargo build --release --locked
```

The DLL is `target/x86_64-pc-windows-msvc/release/viper_vicefy.dll`.

## Releasing

Bump `version` in `Cargo.toml`, add a `## v<version>` section to `CHANGELOG.md`, and merge the
change into `main` through a pull request. GitHub Actions builds and attests the DLL, and the
VIper marketplace publishes it after its checks. See
[docs/mod-repos.md](https://github.com/viper-community/viper/blob/main/docs/mod-repos.md).

Don't edit `.github/` or `CODEOWNERS`: they come from the VIper template.

## License

GPL-3.0-or-later. See `LICENSE`.

## Credits

- **deidarazika** (`@davii02_`, [Discord](https://discord.com/users/734985859191013510)) — original song-picker / Spotify clone request & feedback
