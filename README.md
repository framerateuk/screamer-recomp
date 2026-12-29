# Screamer Recomp

**Screamer** (Graffiti / Virgin Interactive, 1995) running natively on Windows 10 / 11 and on the
Steam Deck: no DOSBox, no emulator. The game's own code runs directly on your processor, with a
modern renderer, widescreen, 60 frames a second and controller support around it.

This is a fork of [ScreamerRally-Recomp](https://github.com/Rick-Barber/ScreamerRally-Recomp),
which does the same for Screamer Rally (1997). Screamer is the first game of the series. Its
engine is older and differs from Rally's almost everywhere, so it has its own profile in the
runtime, and the Modern Renderer draws its world from the game's own track data.

> [!IMPORTANT]
> No game files are included. You need your own copy of Screamer: the original CD.

<p align="center"><img src="assets/screenshots/screamer-city-windows.jpg" alt="The red car on the city track's start straight, between tower blocks, on Windows at 3840 x 1600"></p>
<p align="center"><sub>On Windows at 3840 x 1600 with the Modern Renderer.</sub></p>

<table>
  <tr>
    <td width="50%"><img src="assets/screenshots/screamer-village-deck.jpg" alt="Chasing the pack past a village on the mountain track, on the Steam Deck"></td>
    <td width="50%"><img src="assets/screenshots/screamer-tunnel-deck.jpg" alt="Leaving a tunnel on the same track, a rival ahead"></td>
  </tr>
</table>
<p align="center"><sub>On the Steam Deck (16:10) with the Modern Renderer.</sub></p>

## What you get

- **The Modern Renderer**: the world drawn in sharp, high-resolution 3D by a modern Direct3D 11
  renderer, from the game's own models and textures. The cars and their shadows are drawn by it
  too; the game's HUD and effects are laid over them as they were.
- **Widescreen** that shows more at the sides (Hor+), at any aspect ratio. The HUD moves to the
  edges of the screen.
- **A longer draw distance**: the track and scenery are drawn more than twice as far as the
  original's.
- **60 frames a second**: extra frames drawn between the game's steps, for smooth motion with
  unchanged physics.
- **Controllers** (XInput; see [Controllers](#controllers) for PlayStation and other pads),
  keyboard, or both.
- **The original look** if you want it: switch the renderer to "Original (Software)" in the
  settings (F12), the game's own drawing at 640 x 480, as in 1995.
- The CD music, from your disc image.

## Setting up

Download `ScreamerRecomp-<version>.zip` from the [Releases](../../releases) page. The same
download works on Windows and on the Steam Deck.

1. Install Screamer from your CD, as in 1995 (for example in DOSBox). This makes a `SCREAMER`
   folder with `SCREAMER.CFG`, `STARTH.EXE` and `CONFIG` in it.
2. Unzip the download into a new folder.
3. Copy the `SCREAMER` folder into it.
4. Make an image of your Screamer CD (`.cue` and `.bin`, `.iso` or `.mds`) and put it in a
   folder named `disc` beside the program. With a `.cue` / `.bin` image you get the CD music too.
5. Run `ScreamerRecomp.exe`.

The folder then looks like this:

```
ScreamerRecomp.exe
SCREAMER\      (the installed game)
disc\          (your CD image, e.g. Screamer.cue and Screamer.bin)
```

If something is missing, a message says what.

### Steam Deck

1. Set up the folder as above, anywhere on the Deck (for example in `~/Games/Screamer`).
2. In Desktop Mode, open Steam: *Games > Add a Non-Steam Game to My Library*, browse to
   `ScreamerRecomp.exe` and add it.
3. In the shortcut's *Properties*:
   - *Compatibility*: force **Proton 11**.
   - *Launch options*: `PROTON_USE_WOW64=1 SR_COOPERATIVE_TIMER=1 %command%`
4. Back in Gaming Mode, play.

## Playing

| | |
|---|---|
| **F12** (controller: Back / View) | settings: renderer, filtering, widescreen, frame rate, controls, CRT shaders ... The game pauses while they are open. |
| **Alt+Enter** | window / fullscreen |
| **C** (controller: Y, or the right stick click) | next view: bumper, cockpit, chase, far chase (**F1** to **F4** pick one) |
| **M** (controller: X) | map zoom: steps through the map's zoom levels |

Settings are kept in `data\settings.ini` next to the program; the game's own settings, records
and replays in `data\C\SR`. Your `SCREAMER` folder is never changed. If the game does not
start, `logs\runtime.log` says why.

### Controllers

The game needs an **XInput** controller, such as an Xbox pad. PlayStation (DualShock 4, DualSense),
Switch and other controllers that aren't XInput need one of these to appear as one:

- **Steam Input:** add `ScreamerRecomp.exe` to Steam as a non-Steam game, turn on Steam Input for
  your controller, and start the game from Steam.
- **DS4Windows** for PlayStation controllers on Windows.

Connect the controller before you start the game. On the Steam Deck the built-in controls work as
they are.

## Known limits

- The Modern Renderer is for the 640 x 480 program (`STARTH.EXE`), the one the program runs.
- The game itself still leaves out cars that are very far away, although the Modern Renderer
  draws the track further.
- The intro's titles were drawn for 4:3 and stay in the middle of a wide screen.

## How it works

Everything in the [upstream project's description](docs/README-ScreamerRally-Recomp.md#how-it-works)
applies: the original 32-bit DOS program is loaded unchanged and runs on the CPU, while DOS,
DOS/4GW, the timers, the HMI sound library and MSCDEX are reimplemented in Rust. Screamer adds:

- **Its own profile** (`crates/sr-runtime/src/profile/screamer.rs`): only the Watcom start-up and
  the joystick routines match Rally's code; the frame timer, the sound (HMI SOS 3, on the
  program's own mixer) and the segment-register sites are Screamer's own.
- **A VGA / VESA screen** (`crates/sr-runtime/src/vga.rs`) for a game that draws in software:
  video memory, banks and palette are shown through Direct3D 11.
- **VGA and DOS memory at their true addresses** (`apps/screamer/src/dosmem.rs`): the game
  writes its picture to A0000h and keeps DOS memory at C0000h-FFFFFh. Windows fills the bottom
  megabyte of a new process before a launcher could reserve it, so the program is linked at
  90000h with a block of padding first in its code, and that block becomes the two areas.
- **The Modern Renderer for Screamer** (`crates/sr-runtime/src/profile/screamer_scene.rs`): the
  scene (models, 8-bit texture pages, the statics of every track cell) is read from the game's
  memory once a race. Each frame the game's camera goes to the renderer, which draws the world
  under the game's picture: the game fills a key colour where its world would be and draws its
  effects and HUD as before. The cars are drawn by the renderer too, in the game's own part and
  polygon order, with their shadows from the game's blend table.
- **Widescreen HUD**: the game's 4:3 picture is split into its HUD elements, which are anchored
  to the edges of the wider view.
- **60 frames a second**: at every display refresh the world is drawn at its time on screen,
  blended between the game's steps (camera and cars), a steady two steps behind.

The changes for Screamer are in the commits from `c1f3922` on.

## Building from source

On Windows 10 / 11, with Visual Studio 2022 (C++ build tools) and Rust (stable) with the 32-bit
target:

```powershell
rustup target add i686-pc-windows-msvc
cargo build --release -p screamer --no-default-features
```

The program is `target\i686-pc-windows-msvc\release\ScreamerRecomp.exe`. This repository builds
Screamer only. On macOS or Linux, [cargo-xwin](https://github.com/rust-cross/cargo-xwin) builds
the same with
`cargo xwin build --release --target i686-pc-windows-msvc -p screamer --no-default-features`.

The CRT shader library (`crt-shaders.pak`) is the upstream release's; see the
[upstream build notes](docs/README-ScreamerRally-Recomp.md#building-from-source).

## Legal

This project contains **no part of the original game**: no game data and no executables. It
runs the copy you provide and never modifies it. The program's icon is new artwork, not taken
from the game.

*Screamer* is © Graffiti / Virgin Interactive; this project is not affiliated with or endorsed
by them or their successors.

The code is released under the **GNU General Public License v3.0** ([LICENSE](LICENSE)).

## Credits

- **Graffiti** (now Milestone), for the original game, and Virgin Interactive.
- **Rick-Barber**, for [ScreamerRally-Recomp](https://github.com/Rick-Barber/ScreamerRally-Recomp),
  on which all of this runs.
- **Cyberbonzo**, for the [Proton fixes](https://github.com/Cyberbonzo/ScreamerRally-Recomp)
  that make it run on the Steam Deck.
- **mausimus**, for ShaderGlass, and the libretro shader authors (CRT emulation).
- The Screamer work was developed with [Claude Code](https://claude.com/claude-code).
