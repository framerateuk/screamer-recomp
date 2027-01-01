# Screamer Enhanced

**The GPU version of Screamer we didn't get in 1995: high res, widescreen and 60 frames a second.**

<p align="center">
  <img src="assets/screenshots/screamer-city-windows.jpg" width="100%" alt="Screamer Enhanced on Windows at 3840 x 1600: the red car on the city track's start straight, between tower blocks">
</p>
<p align="center"><em>On Windows at 3840 x 1600 (21:9 ultrawide).</em></p>

<p align="center">
  <img src="assets/screenshots/screamer-village-deck.jpg" width="49%" alt="Screamer Enhanced on the Steam Deck: chasing the pack past a village on the mountain track">
  <img src="assets/screenshots/screamer-tunnel-deck.jpg" width="49%" alt="Screamer Enhanced on the Steam Deck: leaving a tunnel on the mountain track, a rival ahead">
</p>
<p align="center"><em>On the Steam Deck (1280 x 800) with the Modern Renderer.</em></p>

**Screamer** (Graffiti / Virgin Interactive, 1995) running natively on Windows 10 / 11 and on the Steam Deck: no DOSBox,
no emulator. The game's own code runs directly on your processor, with a modern renderer, widescreen, high frame rates
and controller support around it.

> [!IMPORTANT]
> No game files are included. You need your own copy of Screamer: the original CD.

## What this project is (and what it isn't)

This project is about keeping an old game going: getting it to work on modern systems, in a way that suits modern screens and modern
controllers and does what players expect today, so that people can keep playing the games they own.

It **isn't** a remaster. There are no new car models, no hi-res textures and no attempt to make everything HD or 4K. The cars, the
tracks and the music are the ones from the 1995 CD. They are drawn sharply, smoothly and at the shape of your screen, and the game
underneath is still the original.

There is no official remake or remaster of the 1995 game itself that I know of. Milestone, the studio that Graffiti became, brought the
name back in 2026 with an all-new *Screamer*: if you like this one, have a look at it, and support the people keeping these games alive.

## What's new

### The picture

- **The Modern Renderer**: the original drew everything in software and never had a 3D card version. Here the tracks,
  scenery, cars and their shadows are drawn on the GPU (Direct3D 11) at your display's resolution, with bilinear
  filtering and render scaling. The game's own HUD and effects are laid over them.
- **Widescreen**, at any aspect ratio up to ultrawide: you see more at the sides (Hor+), nothing is stretched. The HUD
  moves out to the edges of the screen.
- **A longer view**: the track and scenery are drawn more than twice as far as in 1995.
- **60 frames a second, or your display's refresh rate**: extra frames are drawn between the game's steps, for smooth
  motion with unchanged physics.

### CRT emulation

Miss the old monitor? The CRT tab in the settings turns the picture into that of a cathode-ray tube, scanlines, curved
glass and all:

- **108 RetroArch CRT shaders** (crt-royale, crt-geom, crt-guest-advanced, crt-lottes, newpixie and many more), through a
  built-in port of [ShaderGlass](https://github.com/mausimus/ShaderGlass).
- Works with the new renderer and with the original picture.
- Every shader's own settings can be changed, with search, favourites and saved profiles.

### The controls

- **Controllers as they should be**: analogue steering and pedals, gears on the bumpers, and the menus on the D-pad.
  Already calibrated and set up from the first start.
- **A button for the next view**: one press of Y (or C) steps through the four cameras, which the original only had on
  F1 to F4.
- **A settings menu** in the game (F12, or View), which stops the race while it is open.

### The rest

- **No DOS, no setup program for your sound card**: the sound effects play through Windows, and the CD's music is played
  from your image.
- **Your installed game is never changed**: settings, records and replays are kept beside the program.
- **The original look** is still there: set the renderer to *Original (Software)*, the game's own drawing at 640 x 480.

## Setting up

1. Install Screamer from your CD, as in 1995 (for example in DOSBox). This makes a `SCREAMER` folder with
   `SCREAMER.CFG`, `STARTH.EXE` and `CONFIG` in it.
2. Make a new folder and unzip this program into it.
3. Copy the `SCREAMER` folder into it.
4. Put your CD in a folder named `disc` beside the program, as a CD image (`.cue` and `.bin`).
5. Run `ScreamerEnhanced.exe`.

```
ScreamerEnhanced.exe
SCREAMER\      (the installed game)
disc\          (your CD image, e.g. Screamer.cue and Screamer.bin)
```

If something is missing, a message says what.

**Keep the CD image:** the program needs it, and the music is played from it. An `.iso` works too, but has no music.
The music tracks have to be raw (`.bin`) or `.wav`: from a copy with MP3, OGG or FLAC tracks there is no music.

To update, put the new `ScreamerEnhanced.exe` in place of the old one (up to version 0.1.3 it was called `ScreamerRecomp.exe`: delete
that, and point your Steam shortcut at the new name). Your settings, records and replays stay.

### Steam Deck

1. Set up the folder as above, anywhere on the Deck.
2. In Desktop Mode, open Steam: *Games > Add a Non-Steam Game to My Library*, browse to `ScreamerEnhanced.exe` and add it.
3. In the shortcut's *Properties*:
   - *Compatibility*: force **Proton 11**.
   - *Launch options*: `PROTON_USE_WOW64=1 %command%`
4. Back in Gaming Mode, play.

## Controls

| Action | Controller | Keyboard |
|---|---|---|
| Steer | Left stick or D-pad | Left / Right |
| Accelerate | Right trigger | Up |
| Brake | Left trigger | Down |
| Gear up / down | RB / LB | Alt / Ctrl |
| Next view (bumper, cockpit, chase, far chase) | Y or right stick click | C |
| Pick a view | | F1 / F2 / F3 / F4 |
| Map zoom | X | M |
| The game's pause menu | Menu | Esc |
| **In the menus** | | |
| Move | D-pad | Arrow keys |
| Confirm | A | Enter |
| Back (from the main menu: quit) | B or Menu | Esc |
| **Settings** | | |
| Open / close the settings | View | F12 |
| Previous / next tab | LB / RB | Page Up / Page Down |
| **The window** | | |
| Window / fullscreen | | Alt+Enter |

Plug the controller in before you start the program.

**Controllers: XInput only** (Xbox controllers and pads that act as one). A PlayStation controller (DS4 / DualSense) or
other DirectInput pad is not seen as it is: add the game to Steam as a non-Steam game with Steam Input on, or use
DS4Windows, so that it appears as an Xbox controller.

## Settings

**F12** (controller: View) opens the settings: display and aspect ratio, render scale, texture filtering, frame rate,
VSync, the renderer, volumes, controller dead zones and response, and CRT shaders. The race stops while they are open.
They are kept in `data\settings.ini` beside the program, the game's own settings, records and replays in `data\C\SR`. If
the game does not start, `logs\runtime.log` says why.

- **Renderer** (Graphics): the *Modern Renderer* by default. *Original (Software)* is the game's own drawing. A change
  applies from the next race.
- **Race frame rate** (Graphics): *Interpolated (smooth)* by default. *Original* shows the game's own steps only.
- **Sound effect mixing** (Audio): at 11 kHz by default, as the game's own sound driver did. *Full rate* is smoother when the engines
  change pitch.

## Known limits

- The menus are the game's 640 x 480 pictures: black bars at the sides on a wide screen. The intro's titles stay in the
  middle of it too.
- The game itself still leaves out cars that are very far away, although the track is drawn further.

If something looks wrong, see [Issues and Pull Requests](#issues-and-pull-requests).

## Issues and Pull Requests

**Found a bug? Please report it.** Real problems get looked at, and a good report is what gets them fixed. I need to be able to make it
happen here, so please include:

- what you did, step by step, from starting the game to the moment it went wrong,
- what happened, and what you expected instead,
- where in the game it was (which track and where on it, which car, which view, or which menu), and whether it happens every time,
- your version of ScreamerEnhanced, your system (Windows version or Steam Deck, graphics card, screen resolution) and your controller,
- screenshots or a short video, if it is something you can see,
- the file `logs\runtime.log` from straight after it happened.

It also helps to know whether the original picture (Graphics, Renderer: *Original (Software)*) has the same problem.

**Issues made without effort will just be closed.** "It doesn't work" on its own gives me nothing to go on.

**Issues are for bugs, not for feature requests** outside the scope of the original game or the spirit of this enhancement (see
[What this project is](#what-this-project-is-and-what-it-isnt)). Requests for things like new models, new content or new game modes will be closed.

**Want to do something new? Send a pull request**, and I can have a look. Fixes for real bugs are very welcome that way too. Please say
what it changes and how you tested it, and don't include any game files.

And feel free to fork: the code is GPL v3, so you can take it in your own direction.

## How it works

The game's original 32-bit DOS program is loaded unchanged and its code runs directly on your processor. What it expects
around it is written anew in Rust: DOS and its memory, the PC's timers, the graphics card, the sound driver, the CD drive
and the joystick. Nothing of the game itself is in this repository.

This is a fork of [ScreamerRally-Recomp](https://github.com/Rick-Barber/ScreamerRally-Recomp)
([its own description](docs/README-ScreamerRally-Recomp.md)), which does the same for Screamer Rally (1997). Screamer is the first
game of the series, and its engine is older and different almost everywhere, so the main parts here are its own:

- **Its own profile** (`crates/sr-runtime/src/profile/screamer.rs`): the game's clock, frame timer, pause and retrace
  wait, the joystick and the segment-register accesses of its engine.
- **Its sound** (`crates/sr-runtime/src/sos_digi.rs`, `cdaudio.rs`): the functions of HMI's SOS 3 library replaced by a native
  mixer, the CD's tracks played from the image.
- **A VGA / VESA screen** (`crates/sr-runtime/src/vga.rs`) for a game that draws in software, with VGA and DOS memory at
  their true addresses inside the program's own image (`apps/screamer/src/dosmem.rs`).
- **The Modern Renderer for Screamer** (`crates/sr-runtime/src/profile/screamer_scene.rs`): the track, scenery and textures are read
  from the game's memory once a race, the camera, cars and shadows at every step, and all of it is drawn on the GPU under the
  game's picture. The game fills a key colour where its world would be and draws its effects and HUD as before.
- **The widescreen HUD** (`vga.rs`): the game's 4:3 picture is split into its HUD elements, which follow the edges of the
  wider view.
- **60 frames a second**: at every display refresh the world is drawn at its time on screen, blended between the game's
  steps, a steady two steps behind.

## Building from source

With Rust (stable) and [cargo-xwin](https://github.com/rust-cross/cargo-xwin) (or Visual Studio 2022's C++ build tools on
Windows):

```
rustup target add i686-pc-windows-msvc
cargo build --release          # on Windows
cargo xwin build --release     # on Linux or a Mac
```

The program is `target/i686-pc-windows-msvc/release/ScreamerEnhanced.exe`. The CRT shader library (`crt-shaders.pak`) is
in the release zip: put it next to the program for the CRT tab.

## Legal

This project contains **no part of the original game**: no game data and no executables. It runs the copy you provide. The
program's icon is new artwork, not taken from the game.

*Screamer* is © 1995 Graffiti / Virgin Interactive. This project is not affiliated with or endorsed by them or their
successors.

The code is released under the **GNU General Public License v3.0** ([LICENSE](LICENSE)).

## Credits

- **Graffiti** (now Milestone), for the original game, and Virgin Interactive.
- **Rick-Barber**, for [ScreamerRally-Recomp](https://github.com/Rick-Barber/ScreamerRally-Recomp), the runtime
  this project is a fork of, and **Cyberbonzo** for its Proton fixes.
- **mausimus**, for ShaderGlass, and the libretro shader authors (CRT emulation).
- Developed with [Claude Code](https://claude.com/claude-code).
