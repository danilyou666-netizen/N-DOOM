use std::{
    ffi::CString,
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

use nih_plug::prelude::*;
use nih_plug_egui::{
    create_egui_editor,
    egui::{self, Color32, ColorImage, TextureHandle, TextureOptions, Vec2},
    EguiState,
};

const FRAME_WIDTH: usize = 640;
const FRAME_HEIGHT: usize = 400;
const FRAME_PIXELS: usize = FRAME_WIDTH * FRAME_HEIGHT;
const EMBEDDED_WAD: &[u8] = include_bytes!(env!("DOOM_WAD_PATH"));

#[cfg(target_os = "windows")]
#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(vkey: i32) -> i16;
    fn GetForegroundWindow() -> *mut std::ffi::c_void;
    fn GetWindowThreadProcessId(hwnd: *mut std::ffi::c_void, process_id: *mut u32) -> u32;
}

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
}

#[cfg(target_os = "windows")]
fn poll_native_keyboard(native_keys: &mut [bool; 18], capture: bool) {
    // Poll on the engine thread at frame rate, not at the slower GUI repaint rate.
    const KEYS: [(i32, u8); 18] = [
        (0x26, 0xad), (0x28, 0xaf), (0x25, 0xac), (0x27, 0xae),
        (0x1b, 27), (0x0d, 13), (0x09, 9), (0x20, 0xa2),
        (0x11, 0xa3), (0x10, 0xb6),
        (0x57, b'w'), (0x41, b'a'), (0x53, b's'), (0x44, b'd'),
        (0x45, b'e'), (0x51, b'q'), (0x46, b'f'), (0x52, b'r'),
    ];
    for (index, (virtual_key, doom_key)) in KEYS.iter().enumerate() {
        let down = capture && ((unsafe { GetAsyncKeyState(*virtual_key) } as u16) & 0x8000u16) != 0;
        if down != native_keys[index] {
            unsafe { doomfl_push_key(*doom_key, if down { 1 } else { 0 }); }
            native_keys[index] = down;
        }
    }
}

fn embedded_wad_path() -> Result<String, String> {
    let path: PathBuf = std::env::temp_dir().join(format!("doomfl-freedoom1-{}.wad", std::process::id()));
    if !path.is_file() {
        fs::write(&path, EMBEDDED_WAD).map_err(|error| format!("Could not unpack the built-in game data: {error}"))?;
    }
    Ok(path.to_string_lossy().into_owned())
}

extern "C" {
    fn doomfl_engine_init(wad_path: *const std::ffi::c_char) -> i32;
    fn doomfl_engine_tick() -> i32;
    fn doomfl_copy_frame(destination: *mut u32, pixel_count: usize);
    fn doomfl_push_key(key: u8, pressed: i32);
    fn doomfl_push_mouse(dx: i32, dy: i32, buttons: i32);
    fn doomfl_audio_pull_frame(host_rate: f32, left: *mut f32, right: *mut f32);
    fn doomfl_engine_shutdown();
}

struct GameRuntime {
    started: AtomicBool,
    running: Arc<AtomicBool>,
    thread: std::sync::Mutex<Option<thread::JoinHandle<()>>>,
    keyboard_focus: Arc<AtomicBool>,
}

impl Default for GameRuntime {
    fn default() -> Self {
        Self {
            started: AtomicBool::new(false),
            running: Arc::new(AtomicBool::new(false)),
            thread: std::sync::Mutex::new(None),
            keyboard_focus: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl GameRuntime {
    fn start(&self, wad_path: String, editor_state: Arc<EguiState>) -> Result<(), String> {
        if !Path::new(&wad_path).is_file() {
            return Err("WAD file not found. Enter the full path to DOOM.WAD or FREEDOOM1.WAD.".into());
        }
        let wad = CString::new(wad_path).map_err(|_| "The WAD path contains an invalid zero byte.")?;
        if self.started.swap(true, Ordering::AcqRel) {
            return Err("The engine has already been started in this plugin instance.".into());
        }
        self.running.store(true, Ordering::Release);
        let running = self.running.clone();
        let keyboard_focus = self.keyboard_focus.clone();
        // Keep the CString allocation alive while the C engine reads its pointer.
        let handle = thread::Builder::new()
            .name("N-DOOM engine".into())
            .spawn(move || {
                let initialized = unsafe { doomfl_engine_init(wad.as_ptr()) };
                if initialized == 0 {
                    running.store(false, Ordering::Release);
                    return;
                }
                let mut native_keys = [false; 18];
                while running.load(Ordering::Acquire) {
                    if editor_state.is_open() {
                        #[cfg(target_os = "windows")]
                        {
                            let hwnd = unsafe { GetForegroundWindow() };
                            let mut foreground_pid = 0u32;
                            if !hwnd.is_null() {
                                unsafe { GetWindowThreadProcessId(hwnd, &mut foreground_pid); }
                            }
                            let capture = keyboard_focus.load(Ordering::Acquire)
                                && !hwnd.is_null()
                                && foreground_pid == unsafe { GetCurrentProcessId() };
                            poll_native_keyboard(&mut native_keys, capture);
                        }
                        if unsafe { doomfl_engine_tick() } == 0 {
                            running.store(false, Ordering::Release);
                            break;
                        }
                        thread::sleep(Duration::from_millis(1));
                    } else {
                        keyboard_focus.store(false, Ordering::Release);
                        thread::sleep(Duration::from_millis(50));
                    }
                }
                unsafe { doomfl_engine_shutdown() };
            })
            .map_err(|error| {
                self.running.store(false, Ordering::Release);
                self.started.store(false, Ordering::Release);
                format!("Could not start the game thread: {error}")
            })?;
        if let Ok(mut slot) = self.thread.lock() {
            *slot = Some(handle);
        }
        Ok(())
    }
}

#[derive(Default)]
struct DoomGui {
    wad_path: String,
    status: String,
    texture: Option<TextureHandle>,
    frame: Vec<u32>,
    last_mouse_buttons: i32,
    game_focused: bool,
}

struct DoomFl {
    params: Arc<DoomParams>,
    runtime: Arc<GameRuntime>,
    wad_path: Option<String>,
    sample_rate: f32,
}

#[derive(Params)]
struct DoomParams {
    #[persist = "editor-state"]
    editor_state: Arc<EguiState>,
}

impl Default for DoomFl {
    fn default() -> Self {
        // EguiState::from_size() already returns an Arc<EguiState>.
        let editor_state = EguiState::from_size(960, 760);
        let runtime = Arc::new(GameRuntime::default());
        // Do not start the native engine while the host is merely scanning or
        // instantiating the plugin. Start it on the first actual editor frame.
        let wad_path = embedded_wad_path().ok();
        Self {
            params: Arc::new(DoomParams { editor_state }),
            runtime,
            wad_path,
            sample_rate: 44100.0,
        }
    }
}

impl Drop for DoomFl {
    fn drop(&mut self) {
        self.runtime.running.store(false, Ordering::Release);
        if let Ok(mut slot) = self.runtime.thread.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
    }
}


impl Plugin for DoomFl {
    const NAME: &'static str = "N-DOOM";
    const VENDOR: &'static str = "TG: @n_applications";
    const URL: &'static str = "https://t.me/n_applications";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: std::num::NonZeroU32::new(2),
        main_output_channels: std::num::NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn initialize(
        &mut self,
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        _context: &mut impl InitContext<Self>,
    ) -> bool {
        self.sample_rate = buffer_config.sample_rate;
        true
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        let runtime = self.runtime.clone();
        let editor_state = self.params.editor_state.clone();
        let wad_path = self.wad_path.clone();
        create_egui_editor(
            editor_state.clone(),
            DoomGui::default(),
            |_, _| {},
            move |ctx, _setter, state| {
                if !runtime.started.load(Ordering::Acquire) {
                    if let Some(path) = wad_path.as_ref() {
                        let _ = runtime.start(path.clone(), editor_state.clone());
                    }
                }
                nih_plug_egui::resizable_window::ResizableWindow::new("n-doom-resize")
                    .min_size([720.0, 560.0])
                    .show(ctx, &editor_state, |ui| {
                    ui.heading("N-DOOM");
                    ui.label("Freedoom • embedded game data • 640 × 400");
                    if runtime.started.load(Ordering::Acquire) && !runtime.running.load(Ordering::Acquire) {
                        ui.label("The game engine stopped. The bundled game data may be incompatible with this engine build.");
                    }
                    let events = ctx.input(|input| input.events.clone());
                    if state.frame.len() != FRAME_PIXELS {
                        state.frame.resize(FRAME_PIXELS, 0);
                    }
                    if runtime.started.load(Ordering::Acquire) {
                        if !runtime.running.load(Ordering::Acquire) && state.status.is_empty() {
                            state.status = "The engine stopped after an error. Check that the selected IWAD is valid.".into();
                        }
                        unsafe { doomfl_copy_frame(state.frame.as_mut_ptr(), state.frame.len()) };
                        let pixels = state.frame.iter().map(|pixel| {
                            Color32::from_rgb(
                                ((pixel >> 16) & 0xff) as u8,
                                ((pixel >> 8) & 0xff) as u8,
                                (pixel & 0xff) as u8,
                            )
                        }).collect();
                        let image = ColorImage {
                            size: [FRAME_WIDTH, FRAME_HEIGHT],
                            pixels,
                        };
                        if let Some(texture) = state.texture.as_mut() {
                            texture.set(image, TextureOptions::NEAREST);
                        } else {
                            state.texture = Some(ctx.load_texture("doom-frame", image, TextureOptions::NEAREST));
                        }
                    }
                    let available_width = ui.available_width().max(160.0);
                    let game_size = Vec2::new(available_width, available_width * (FRAME_HEIGHT as f32 / FRAME_WIDTH as f32));
                    if let Some(texture) = state.texture.as_ref() {
                        let response = ui.add(
                            egui::Image::new((texture.id(), game_size))
                                .sense(egui::Sense::click_and_drag()),
                        );
                        if response.clicked() {
                            state.game_focused = true;
                        }
                        // Keep keyboard focus on the game surface while the plugin
                        // editor is open. FL Studio's embedded editor can otherwise
                        // move focus back to the host after the mouse click.
                        if state.game_focused {
                            response.request_focus();
                        }
                        // Forward relative pointer motion and button transitions to
                        // DoomGeneric. The upstream i_input.c mouse path is patched
                        // at build time to turn these into native ev_mouse events.
                        let pointer_inside = response.hovered() || response.dragged();
                        // Preserve every button edge from egui's event stream. Sampling
                        // button_down() alone can miss a fast click between two frames.
                        let mut event_buttons = state.last_mouse_buttons;
                        for event in &events {
                            if let egui::Event::PointerButton { pos, button, pressed, .. } = event {
                                if *pressed && !response.rect.contains(*pos) {
                                    state.game_focused = false;
                                }
                                let mask = match button {
                                    egui::PointerButton::Primary => 1,
                                    egui::PointerButton::Secondary => 2,
                                    egui::PointerButton::Middle => 4,
                                    _ => 0,
                                };
                                if mask != 0 && (response.rect.contains(*pos) || event_buttons != 0) {
                                    if *pressed { event_buttons |= mask; } else { event_buttons &= !mask; }
                                    unsafe { doomfl_push_mouse(0, 0, event_buttons); }
                                }
                            }
                        }
                        let (mouse_delta, mouse_buttons) = ctx.input(|input| {
                            let buttons =
                                (if input.pointer.button_down(egui::PointerButton::Primary) { 1 } else { 0 })
                                | (if input.pointer.button_down(egui::PointerButton::Secondary) { 2 } else { 0 })
                                | (if input.pointer.button_down(egui::PointerButton::Middle) { 4 } else { 0 });
                            (input.pointer.delta(), buttons)
                        });
                        if pointer_inside || event_buttons != 0 || state.last_mouse_buttons != 0 {
                            if mouse_delta.x.abs() > 0.01 || mouse_delta.y.abs() > 0.01
                                || mouse_buttons != event_buttons
                            {
                                unsafe {
                                    doomfl_push_mouse(mouse_delta.x.round() as i32, mouse_delta.y.round() as i32, mouse_buttons);
                                }
                            }
                            state.last_mouse_buttons = mouse_buttons;
                        } else {
                            state.last_mouse_buttons = 0;
                        }
                        // The engine thread polls while this surface owns focus.
                        runtime.keyboard_focus.store(state.game_focused, Ordering::Release);
                    } else {
                        ui.allocate_ui_with_layout(
                            game_size,
                            egui::Layout::centered_and_justified(egui::Direction::TopDown),
                            |ui| {
                                ui.label("Starting DOOM…");
                            },
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.label("Menu / game controls:");
                        if ui.button("↑").clicked() {
                            unsafe { doomfl_push_key(0xad, 1); doomfl_push_key(0xad, 0); }
                        }
                        if ui.button("↓").clicked() {
                            unsafe { doomfl_push_key(0xaf, 1); doomfl_push_key(0xaf, 0); }
                        }
                        if ui.button("Select").clicked() {
                            unsafe { doomfl_push_key(13, 1); doomfl_push_key(13, 0); }
                        }
                        if ui.button("Back").clicked() {
                            unsafe { doomfl_push_key(27, 1); doomfl_push_key(27, 0); }
                        }
                    });
                    ui.small("Game data is built into this plugin. Use the buttons or keyboard: arrows / WASD, Enter, Esc, Ctrl and Space.");
                });
                ctx.request_repaint_after(Duration::from_millis(33));
            },
        )
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        _context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let host_rate = self.sample_rate;
        for mut frame in buffer.iter_samples() {
            let mut game_left = 0.0f32;
            let mut game_right = 0.0f32;
            unsafe {
                doomfl_audio_pull_frame(host_rate, &mut game_left, &mut game_right);
            }
            for (channel, sample) in frame.iter_mut().enumerate() {
                match channel {
                    0 => *sample += game_left,
                    1 => *sample += game_right,
                    _ => {}
                }
            }
        }
        ProcessStatus::Normal
    }
}

impl ClapPlugin for DoomFl {
    const CLAP_ID: &'static str = "com.danilyou666.n-doom";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Classic DOOM inside a DAW. Supported by N-Tune. TG: @n_applications");
    const CLAP_MANUAL_URL: Option<&'static str> = Some("https://t.me/n_applications");
    const CLAP_SUPPORT_URL: Option<&'static str> = Some("https://t.me/n_applications");
    const CLAP_FEATURES: &'static [ClapFeature] = &[ClapFeature::Utility];
}

impl Vst3Plugin for DoomFl {
    const VST3_CLASS_ID: [u8; 16] = *b"NDOOMVST3PLUGIN!";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] = &[Vst3SubCategory::Fx];
}

nih_export_clap!(DoomFl);
nih_export_vst3!(DoomFl);
