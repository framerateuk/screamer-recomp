# Screamer 2 Recomp

**Screamer 2** (Milestone / Virgin Interactive, 1996) running natively on Windows 10 / 11 and
on the Steam Deck: no DOSBox, no emulator. The game's own code runs directly on your processor,
with a modern renderer, widescreen, 60 frames a second and controller support around it.

This is a fork of [ScreamerRally-Recomp](https://github.com/Rick-Barber/ScreamerRally-Recomp),
which does the same for Screamer Rally (1997). The two games share most of their engine, so
Screamer 2 runs on the same runtime through a map of where each part of the engine moved
between the two programs.

> [!IMPORTANT]
> No game files are included. You need your own copy of Screamer 2: the GOG release, or the
> original CD.

<p align="center">
  <img src="assets/screenshots/screamer2-ultrawide.jpg" alt="Racing through the woods in 21:9 ultrawide with the Claude Renderer">
</p>

<table>
  <tr>
    <td width="50%"><img src="assets/screenshots/screamer2-title.jpg" alt="The title screen's attract mode on the streets of the city track"></td>
    <td width="50%"><img src="assets/screenshots/screamer2-race-deck.jpg" alt="A wet race on the Steam Deck, chasing the pack"></td>
  </tr>
  <tr>
    <td align="center"><sub>The attract mode, widescreen on the Steam Deck</sub></td>
    <td align="center"><sub>In the rain on the Steam Deck (16:10)</sub></td>
  </tr>
</table>
<p align="center"><sub>Above: 21:9 ultrawide on Windows. All with the Claude Renderer.</sub></p>

## What you get

- **The Claude Renderer**: Rally Recomp's modern Direct3D 11 renderer, with sharp
  high-resolution 3D, the original's transparency and scenery, and a 300 % draw distance.
- **Widescreen** that shows more at the sides (Hor+), at any aspect ratio.
- **60 frames a second**: extra frames drawn between the game's 33 steps a second, for smooth
  motion with unchanged physics.
- **Controllers** (XInput, with vibration), keyboard, or both.
- **The original look** if you want it: switch to the original Glide renderer in the settings
  (F12). Bilinear filtering is on by default, as on a 3dfx Voodoo card.
- The CD music, from your disc image.

## Setting up

Download `Screamer2Recomp-<version>.zip` from the [Releases](../../releases) page. The same
download works on Windows and on the Steam Deck.

**If you have Screamer 2 from GOG:**

1. Unzip the download into your Screamer 2 game folder (the one with `GAME.GOG` in it).
2. Run `Screamer2Recomp.exe`.

**If you have the Screamer 2 CD:**

1. Unzip the download into a new folder.
2. Put an image of your Screamer 2 CD in the same folder: `.cue` and `.bin`, `.iso` or `.mds`.
   With a `.cue` / `.bin` image you get the CD music too.
3. Put an image of your **Screamer Rally** CD there as well. The game needs the 3dfx version of
   Screamer 2, `S2_3DFX.EXE`, from Virgin's "Screamer 2 Patch for 3D Cards", which shipped on
   the Screamer Rally CD. The program takes it from there by itself. If you already have the
   file `S2_3DFX.EXE`, you can put that in the folder instead.
4. Run `Screamer2Recomp.exe`.

The first run finds everything by itself. If something is missing, a message says what.

### Steam Deck

1. Set up the folder as above, anywhere on the Deck (for example in `~/Games/Screamer2`). For
   the GOG release, install the game with [Heroic](https://heroicgameslauncher.com/) or copy
   its folder from a PC.
2. In Desktop Mode, open Steam: *Games > Add a Non-Steam Game to My Library*, browse to
   `Screamer2Recomp.exe` and add it.
3. In the shortcut's *Properties*:
   - *Compatibility*: force **Proton 11**.
   - *Launch options*: `PROTON_USE_WOW64=1 SR_COOPERATIVE_TIMER=1 %command%`
4. Back in Gaming Mode, play.

## Playing

| | |
|---|---|
| **F12** (controller: Back / View) | settings: renderer, filtering, widescreen, controls, CRT shaders ... |
| **Alt+Enter** | window / fullscreen |

Settings are kept in `data\settings.ini` next to the program, saves and replays in `data\C\SR`.
If the game does not start, `logs\runtime.log` says why.

## Known limits

- The visibility at the 300 % draw distance is much better than the original's but not
  perfect: now and then a far building or a stretch of road ahead appears late.
- Only the 3dfx program (`S2_3DFX.EXE`, the one on the Screamer Rally CD and in GOG's release)
  is supported. The later static-linked `s23dfx.exe` is a different build.

## How it works

Everything in the [upstream project's description](docs/README-ScreamerRally-Recomp.md#how-it-works)
applies: the original 32-bit DOS program is loaded unchanged and runs on the CPU, while DOS,
DOS/4GW, the timers, the HMI sound library, MSCDEX and the 3dfx Glide card are reimplemented in
Rust. On top of that, for Screamer 2:

- **An address map** (`crates/sr-runtime/src/profile/s2_3dfx_map.rs`) translates every
  address the runtime knows in Screamer Rally's `STRT3FX.EXE` to Screamer 2's `S2_3DFX.EXE`.
  It is made by `tools/screamer2/addrmap.py`, which compares the two programs with their
  relocations masked out (so code that only moved compares equal), plus a few ranges checked
  by hand. Hooks whose bytes are not found in Screamer 2 are skipped with a warning.
- **A second polygon clipper** that Rally never runs but Screamer 2's 3D menu does: its 40
  segment-register accesses are patched like the first clipper's.
- **Per-texture colour keys**: Screamer 2's animated materials use a different transparent
  colour in each frame.
- **Finding the game**: GOG's folder (its `GAME.DAT` is a cue sheet), or the CD image alone,
  which the game runs from as after a full installation; the 3dfx program is read from the
  Screamer Rally CD image and checked by its SHA-256.

The changes to the runtime are in the commits after `26ef14a`.

## Building from source

On Windows 10 / 11, with Visual Studio 2022 (C++ build tools) and Rust (stable) with the 32-bit
target:

```powershell
rustup target add i686-pc-windows-msvc
cargo build --release -p screamer --no-default-features
```

The program is `target\i686-pc-windows-msvc\release\ScreamerRecomp.exe`. There are no build
switches: this repository builds Screamer only. On macOS or Linux,
[cargo-xwin](https://github.com/rust-cross/cargo-xwin) builds the same with
`cargo xwin build --release --target i686-pc-windows-msvc -p screamer --no-default-features`.

The CRT shader library (`crt-shaders.pak`) is the upstream release's; see the
[upstream build notes](docs/README-ScreamerRally-Recomp.md#building-from-source).

## Legal

This project contains **no part of the original game**: no game data and no executables. It
runs the copy you provide and never modifies it.

*Screamer 2* and *Screamer Rally* are © Milestone / Virgin Interactive; this project is not
affiliated with or endorsed by them.

The code is released under the **GNU General Public License v3.0** ([LICENSE](LICENSE)).

## Credits

- **Milestone**, for the original game, and Virgin Interactive for the 3D card patch.
- **Rick-Barber**, for [ScreamerRally-Recomp](https://github.com/Rick-Barber/ScreamerRally-Recomp),
  on which all of this runs.
- **Cyberbonzo**, for the [Proton fixes](https://github.com/Cyberbonzo/ScreamerRally-Recomp)
  that make it run on the Steam Deck.
- **mausimus**, for ShaderGlass, and the libretro shader authors (CRT emulation).
- The Screamer 2 work was developed with [Claude Code](https://claude.com/claude-code).
