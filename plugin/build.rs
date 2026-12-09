use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=DOOM_WAD_PATH");
    println!("cargo:rerun-if-env-changed=VCPKG_ROOT");
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.parent().unwrap();
    let engine = root.join("third_party/doomgeneric/doomgeneric");
    let platform = root.join("engine/doomfl_platform.c");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let upstream_system = engine.join("i_system.c");
    let patched_system = out_dir.join("doomfl_i_system.c");
    let upstream_sdl_sound = engine.join("i_sdlsound.c");
    let patched_sdl_sound = out_dir.join("doomfl_i_sdlsound.c");
    let upstream_main = engine.join("d_main.c");
    let patched_main = out_dir.join("doomfl_d_main.c");
    let upstream_input = engine.join("i_input.c");
    let patched_input = out_dir.join("doomfl_i_input.c");
    let compat_include = out_dir.join("compat");
    fs::create_dir_all(&compat_include).expect("Could not create MSVC compatibility include directory");
    fs::write(
        compat_include.join("strings.h"),
        "#pragma once\n#include <string.h>\n#ifndef strcasecmp\n#define strcasecmp _stricmp\n#endif\n#ifndef strncasecmp\n#define strncasecmp _strnicmp\n#endif\n",
    ).expect("Could not write MSVC strings.h compatibility shim");

    println!("cargo:rerun-if-changed={}", platform.display());
    println!("cargo:rerun-if-changed={}", upstream_system.display());
    println!("cargo:rerun-if-changed={}", upstream_sdl_sound.display());
    println!("cargo:rerun-if-changed={}", upstream_main.display());
    println!("cargo:rerun-if-changed={}", upstream_input.display());
    println!("cargo:rerun-if-changed={}", engine.join("Makefile.win").display());

    let vcpkg_root = PathBuf::from(env::var("VCPKG_ROOT")
        .expect("VCPKG_ROOT must point to the installed vcpkg directory"));
    let triplet = vcpkg_root.join("installed/x64-windows-static");
    let sdl_include = triplet.join("include");
    if !sdl_include.join("SDL2/SDL.h").is_file() {
        panic!("SDL2 headers not found under {}", sdl_include.display());
    }

    let makefile = fs::read_to_string(engine.join("Makefile.win"))
        .expect("DoomGeneric Windows source manifest is missing");
    let source_line = makefile.lines()
        .find(|line| line.trim_start().starts_with("SRC_DOOM ="))
        .expect("SRC_DOOM list not found in Makefile.win");

    // Prevent a fatal Doom engine error from calling exit(-1) and terminating
    // the DAW process. The patched function longjmps back to the guarded FFI call.
    let system_source = fs::read_to_string(&upstream_system)
        .expect("DoomGeneric i_system.c is missing");
    let declared = system_source.replace(
        "#include \"i_system.h\"",
        "#include \"i_system.h\"\n\nextern void doomfl_engine_error_exit(void);",
    );
    let patched = declared.replace("exit(-1);", "doomfl_engine_error_exit();");
    if patched == system_source {
        panic!("Expected fatal exit call was not found in DoomGeneric i_system.c");
    }
    fs::write(&patched_system, patched).expect("Could not write patched Doom system source");

    // Open the main menu immediately instead of letting the attract-mode demo
    // take over the screen before the player has interacted with the plugin.
    let main_source = fs::read_to_string(&upstream_main)
        .expect("DoomGeneric d_main.c is missing");
    let menu_start = main_source.replace(
        "    demosequence = -1;",
        "    demosequence = -1;\n    M_StartControlPanel ();",
    );
    if menu_start == main_source {
        panic!("Could not patch D_StartTitle to show the main menu on startup");
    }
    fs::write(&patched_main, menu_start).expect("Could not write patched Doom main source");

    // Bridge host mouse motion and buttons into Doom's native ev_mouse events.
    // The upstream DoomGeneric i_input.c has SDL mouse handling commented out,
    // so simply forwarding pointer deltas from Rust would otherwise do nothing.
    let input_source = fs::read_to_string(&upstream_input)
        .expect("DoomGeneric i_input.c is missing");
    let mouse_poll = r#"
    {
        extern int DG_GetMouse(int *dx, int *dy, int *buttons);
        extern boolean menuactive;
        static int mouse_remainder_x = 0, mouse_remainder_y = 0;
        static int previous_buttons = 0;
        int raw_dx = 0, raw_dy = 0, mouse_buttons = previous_buttons;
        int dx = 0, dy = 0, next_buttons = 0;
        while (DG_GetMouse(&dx, &dy, &next_buttons))
        {
            raw_dx += dx;
            raw_dy += dy;
            if (next_buttons != mouse_buttons) {
                event.type = ev_mouse;
                event.data1 = next_buttons;
                event.data2 = 0;
                event.data3 = 0;
                D_PostEvent(&event);
                mouse_buttons = next_buttons;
            }
        }
        if (menuactive) {
            raw_dx += mouse_remainder_x;
            raw_dy += mouse_remainder_y;
            dx = raw_dx / 4;
            dy = raw_dy / 4;
            mouse_remainder_x = raw_dx - dx * 4;
            mouse_remainder_y = raw_dy - dy * 4;
            if (dx > 8) dx = 8;
            if (dx < -8) dx = -8;
            if (dy > 8) dy = 8;
            if (dy < -8) dy = -8;
        } else {
            dx = raw_dx;
            dy = raw_dy;
            mouse_remainder_x = 0;
            mouse_remainder_y = 0;
        }
        if (dx != 0 || dy != 0 || mouse_buttons != previous_buttons) {
            event.type = ev_mouse;
            event.data1 = mouse_buttons;
            event.data2 = dx;
            event.data3 = -dy;
            D_PostEvent(&event);
        }
        previous_buttons = mouse_buttons;
    }
"#;
    // Insert at the end of I_GetEvent() by matching its braces instead of
    // depending on whitespace/comment formatting in the pinned upstream file.
    let function_start = input_source
        .find("void I_GetEvent(void)")
        .expect("DoomGeneric I_GetEvent() function was not found");
    let function_open = input_source[function_start..]
        .find('{')
        .map(|offset| function_start + offset)
        .expect("DoomGeneric I_GetEvent() opening brace was not found");
    let mut depth = 0i32;
    let mut function_close = None;
    for (offset, byte) in input_source.as_bytes().iter().enumerate().skip(function_open) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    function_close = Some(offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let function_close = function_close
        .expect("DoomGeneric I_GetEvent() closing brace was not found");
    // Drain every queued key transition in one frame; upstream stops after
    // the first key-up and can leave key events backed up.
    let keyup_break = "                D_PostEvent(&event);\n            }\n            break;\n        }";
    let keyup_drained = input_source.replace(
        keyup_break,
        "                D_PostEvent(&event);\n            }\n        }",
    );
    if keyup_drained == input_source {
        panic!("Could not patch the upstream key-up queue break");
    }
    let mut patched_input_text = keyup_drained;
    // The key-up patch shortens the source before the insertion point.
    let removed_before_close = input_source.len() - patched_input_text.len();
    let adjusted_function_close = function_close - removed_before_close;
    patched_input_text.insert_str(adjusted_function_close, &format!("\n{}\n", mouse_poll));
    fs::write(&patched_input, patched_input_text)
        .expect("Could not write patched Doom input source");

    // Use SDL_mixer's normal Doom sound/music implementation, but direct its
    // SDL device to the dummy backend. Mix_SetPostMix copies the final mix into
    // our lock-free queue, which the VST3 audio callback drains into FL Studio.
    let sound_source = fs::read_to_string(&upstream_sdl_sound)
        .expect("DoomGeneric i_sdlsound.c is missing");
    let sound_source = sound_source.replace(
        "    if (SDL_Init(SDL_INIT_AUDIO) < 0)",
        "    SDL_setenv(\"SDL_AUDIODRIVER\", \"dummy\", 1);\n    if (SDL_Init(SDL_INIT_AUDIO) < 0)",
    );
    let sound_source = sound_source.replace(
        "    ExpandSoundData = ExpandSoundData_SDL;",
        "    extern void doomfl_audio_postmix(void *, unsigned char *, int);\n    Mix_SetPostMix(doomfl_audio_postmix, NULL);\n    ExpandSoundData = ExpandSoundData_SDL;",
    );
    if !sound_source.contains("Mix_SetPostMix(doomfl_audio_postmix, NULL);") {
        panic!("Could not install the SDL_mixer post-mix audio bridge");
    }
    fs::write(&patched_sdl_sound, sound_source)
        .expect("Could not write patched Doom SDL sound source");

    let mut build = cc::Build::new();
    build.static_crt(true)
        .include(&compat_include)
        .include(&engine)
        .include(&sdl_include)
        .include(sdl_include.join("SDL2"))
        .file(&platform)
        .define("DOOMGENERIC_RESX", "640")
        .define("DOOMGENERIC_RESY", "400")
        .define("FEATURE_SOUND", None)
        .define("SDL_MAIN_HANDLED", None)
        .flag_if_supported("-fcommon")
        .warnings(false);

    for object in source_line.split_whitespace().skip(2) {
        let Some(stem) = object.strip_suffix(".o") else { continue };
        // Replace the upstream standalone Win32 window and main() with our
        // in-process framebuffer/input backend.
        if stem == "doomgeneric_win" { continue; }
        if stem == "i_system" {
            build.file(&patched_system);
            continue;
        }
        if stem == "d_main" {
            build.file(&patched_main);
            continue;
        }
        if stem == "i_input" {
            build.file(&patched_input);
            continue;
        }
        let source = engine.join(format!("{stem}.c"));
        if !source.is_file() {
            panic!("DoomGeneric source listed in Makefile.win is missing: {}", source.display());
        }
        println!("cargo:rerun-if-changed={}", source.display());
        build.file(source);
    }

    // The SDL sound/music backend and MUS-to-MIDI converter are intentionally
    // added to the Windows source list. They are not part of Makefile.win.
    for source in ["i_sdlmusic.c", "mus2mid.c"] {
        let path = engine.join(source);
        if !path.is_file() {
            panic!("Required Doom sound source is missing: {}", path.display());
        }
        println!("cargo:rerun-if-changed={}", path.display());
        build.file(path);
    }
    build.file(&patched_sdl_sound);
    build.compile("doom_engine");

    // vcpkg-rs emits static SDL2/SDL2_mixer and all transitive dependency links.
    println!("cargo:rerun-if-env-changed=VCPKGRS_TRIPLET");
    vcpkg::Config::new()
        .emit_includes(true)
        .find_package("sdl2-mixer")
        .expect("Could not configure statically linked SDL2_mixer from vcpkg");
    vcpkg::Config::new()
        .emit_includes(true)
        .find_package("sdl2")
        .expect("Could not configure statically linked SDL2 from vcpkg");
    println!("cargo:rustc-link-lib=gdi32");
    println!("cargo:rustc-link-lib=winmm");
}
