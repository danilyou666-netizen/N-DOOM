# N-DOOM

N-DOOM is an unofficial Windows VST3 plugin that embeds the classic DOOM engine in a plugin editor for FL Studio.

## Current implementation

- Rust / NIH-plug provides the VST3 plugin and host integration.
- NIH-plug-egui provides the plugin editor.
- The pinned DoomGeneric source (based on the original DOOM 1.10 code) is compiled into the plugin as native C code.
- A custom Windows platform backend replaces DoomGeneric's standalone window with a guarded 640x400 framebuffer and a queued keyboard input bridge.
- The game simulation and SDL_mixer sound/music engine run on a dedicated thread; the DAW's real-time audio callback never runs the game loop.
- SDL_mixer renders to SDL's dummy audio backend. Its final stereo mix is copied into a lock-free queue and resampled into the VST3 output bus, so DOOM sound effects and music are routed through FL Studio rather than the system audio device.
- The VST3 adds game audio to the host input signal; route the plugin's output to a mixer track and control its level with the FL Studio mixer.

## Build

GitHub Actions builds the Windows x64 VST3 bundle using the native MSVC target and uploads a ZIP artifact.

The repository uses a pinned DoomGeneric submodule. Make sure to clone with submodules enabled:

```powershell
git clone --recurse-submodules https://github.com/whitedorikk/DOOM-FL.git
```

## Run

The Windows GitHub Actions build downloads the official Freedoom 0.13.0 release
and embeds `freedoom1.wad` directly into the VST3 binary. No external WAD file,
file picker, or manual launch button is needed. The game engine starts
automatically when the plugin is instantiated.

Freedoom game data is freely redistributable under its modified BSD license.
The upstream copyright and license notices are available at:
https://github.com/freedoom/freedoom/blob/master/COPYING.adoc

Use WASD, arrow keys, Ctrl and Space. The game pauses while the editor is
closed, and its thread is joined when the plugin unloads. The plugin routes the game's stereo sound effects and music into its VST3 output. Host input audio is passed through and the game mix is added on top.


## Licensing and trademarks

The upstream DOOM source is GPL-2.0. DoomGeneric contains the adapted engine source and its own notices. Any distributed binary derived from this code must comply with the applicable GPL terms, including providing corresponding source and notices. This is an unofficial community project and is not affiliated with or endorsed by id Software or Bethesda.


### Resizable editor and mouse controls

The game viewport scales to the available editor width while preserving the original 16:10 aspect ratio. Resize the plugin editor in the DAW to enlarge or shrink the rendered game. Holding a mouse button over the game view and moving horizontally turns the player left/right (classic DOOM mouse turning).
