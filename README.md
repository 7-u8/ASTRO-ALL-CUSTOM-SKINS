# ASTRO ALL CUSTOM SKINS

A small Windows app that installs and removes custom skin packs for Crash Team Racing Nitro-Fueled
(PS4 dump, USA CUSA13795 v1.21, run on a PC host). Unofficial; not affiliated with the game's owners.

**This repository contains only the program.** It ships no mods, game files or assets. You supply your
own packs, made from content you have the right to use.

## Use

1. Put your packs in a `packs` folder next to the exe.
2. Start the app and choose the game's CUSA folder (the one with `eboot.bin`).
3. With the game closed, press **INJECT** or **RESTORE** on a card. Each skin is independent.

`--status "<CUSA folder>"` prints every pack's state without writing anything.

## Safety

- Refuses while the game runs.
- Checks every entry before the first write; bytes that belong to neither the original nor the pack
  (another mod) stop the whole operation.
- Keeps what it replaces in `backups` next to the exe.
- Writes data first and the archive header last, with a journal that undoes an interrupted write.
- Only the pack's own entries are repointed. New bytes are appended, so archives grow on first install.

## Pack format

```
packs/<id>/pack.json
packs/<id>/<sha256>.bin
```

```json
{ "name": "My skin", "replaces": "Character",
  "entries": [ { "pak": "update.pak", "asset": "path/inside/the/pak",
                 "original": "<sha256 of the game's bytes>", "patched": "<sha256 of the mod's bytes>" } ] }
```

Each `.bin` holds the uncompressed bytes of the hash in its name. An optional
`packs/<id>/image.png` is shown on top of the pack's card.

## Build

`cargo build --release` (and `cargo test`). `rust-toolchain.toml` selects the GNU toolchain; delete it
to use MSVC.

## License

MIT, for the program's source only.
