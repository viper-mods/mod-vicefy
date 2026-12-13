# Vicefy (Phone Music & Chase Soundtrack)

An in-game phone music player for GTA VI, plus a chase soundtrack.

- **Phone Player**: tune and favorite the game's radio stations, or play your own MP3/WAV files
  from `mods\viper-vicefy\music\`. Now Playing banner, auto-pause in cutscenes and water, and an
  optional "require headphones on foot" mode. Keys: Play / Pause `Num 7`, Next `Num 8` (next track of your own music, or the next radio station). Starting the radio on foot puts the game's headphones on.
- **Chase Soundtrack** (formerly Police Chase OST): your own MP3/WAV chase music plays while
  you're wanted and fades out when you escape. Put tracks in `mods\viper-vicefy\chase\` (or
  keep using `mods\viper-police-chase-ost\tracks\`), optionally in `low\`, `mid\` and `high\`
  subfolders by wanted stars.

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
