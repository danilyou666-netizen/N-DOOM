# Native engine bridge

The Windows backend is compiled into the plugin from the pinned DoomGeneric
submodule. It replaces the upstream standalone window backend with a
framebuffer/input bridge.

- The engine owns its simulation thread.
- DG_DrawFrame() copies the completed 640x400 frame into a guarded shared buffer.
- The editor copies the most recent frame for display.
- Key events are queued for Doom's normal input polling.
- The VST audio callback never runs engine code.

The first integration disables Doom's native sound (-nosound). A later audio
bridge can mix game audio into the plugin output without running the engine on
the real-time thread.

The user must select a legally obtained IWAD (or a compatible free IWAD).
No commercial game data is included.
