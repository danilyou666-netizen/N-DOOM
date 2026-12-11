use std::{ffi::CString, fs, path::{Path, PathBuf}, sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex}, thread, time::Duration};
use nih_plug::prelude::*;

pub const FRAME_WIDTH: usize = 640;
pub const FRAME_HEIGHT: usize = 400;
pub const FRAME_PIXELS: usize = FRAME_WIDTH * FRAME_HEIGHT;
const EMBEDDED_WAD: &[u8] = include_bytes!(env!("DOOM_WAD_PATH"));

extern "C" {
    fn doomfl_engine_init(wad_path: *const std::ffi::c_char) -> i32;
    fn doomfl_engine_tick() -> i32;
    pub(crate) fn doomfl_copy_frame(destination: *mut u32, pixel_count: usize);
    pub(crate) fn doomfl_push_key(key: u8, pressed: i32);
    pub(crate) fn doomfl_push_mouse(dx: i32, dy: i32, buttons: i32);
    fn doomfl_audio_pull_frame(host_rate: f32, left: *mut f32, right: *mut f32);
    fn doomfl_engine_shutdown();
}

pub struct GameRuntime {
    started: AtomicBool,
    running: Arc<AtomicBool>,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}
impl Default for GameRuntime {
    fn default() -> Self {
        Self { started: AtomicBool::new(false), running: Arc::new(AtomicBool::new(false)), thread: Mutex::new(None) }
    }
}
impl GameRuntime {
    pub fn start(&self, wad_path: String) -> Result<(), String> {
        if !Path::new(&wad_path).is_file() { return Err("Embedded WAD file is missing".into()); }
        let wad = CString::new(wad_path).map_err(|_| "The WAD path contains an invalid zero byte.")?;
        if self.started.swap(true, Ordering::AcqRel) { return Ok(()); }
        self.running.store(true, Ordering::Release);
        let running = self.running.clone();
        let handle = thread::Builder::new().name("N-DOOM engine".into()).spawn(move || {
            if unsafe { doomfl_engine_init(wad.as_ptr()) } == 0 {
                running.store(false, Ordering::Release);
                return;
            }
            while running.load(Ordering::Acquire) {
                if unsafe { doomfl_engine_tick() } == 0 {
                    running.store(false, Ordering::Release);
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
            unsafe { doomfl_engine_shutdown(); }
        }).map_err(|e| {
            self.running.store(false, Ordering::Release);
            self.started.store(false, Ordering::Release);
            format!("Could not start the game thread: {e}")
        })?;
        if let Ok(mut slot) = self.thread.lock() { *slot = Some(handle); }
        Ok(())
    }
    pub fn stop_and_join(&self) {
        self.running.store(false, Ordering::Release);
        if let Ok(mut slot) = self.thread.lock() {
            if let Some(handle) = slot.take() { let _ = handle.join(); }
        }
    }
}
impl Drop for GameRuntime { fn drop(&mut self) { self.stop_and_join(); } }

fn embedded_wad_path() -> Result<String, String> {
    let path: PathBuf = std::env::temp_dir().join(format!("doomfl-freedoom1-{}.wad", std::process::id()));
    if !path.is_file() { fs::write(&path, EMBEDDED_WAD).map_err(|e| format!("Could not unpack embedded game data: {e}"))?; }
    Ok(path.to_string_lossy().into_owned())
}

#[derive(Params)]
struct DoomParams {}

struct DoomFl {
    params: Arc<DoomParams>,
    runtime: Arc<GameRuntime>,
    wad_path: Option<String>,
    sample_rate: f32,
}
impl Default for DoomFl {
    fn default() -> Self {
        Self { params: Arc::new(DoomParams {}), runtime: Arc::new(GameRuntime::default()), wad_path: embedded_wad_path().ok(), sample_rate: 44100.0 }
    }
}
impl Drop for DoomFl { fn drop(&mut self) { self.runtime.stop_and_join(); } }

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
    fn params(&self) -> Arc<dyn Params> { self.params.clone() }
    fn initialize(&mut self, _layout:&AudioIOLayout, config:&BufferConfig, _context:&mut impl InitContext<Self>)->bool {
        self.sample_rate=config.sample_rate; true
    }
    fn editor(&mut self,_executor:AsyncExecutor<Self>)->Option<Box<dyn Editor>> {
        #[cfg(windows)] { Some(Box::new(editor::DoomEditor { runtime:self.runtime.clone(), wad_path:self.wad_path.clone() })) }
        #[cfg(not(windows))] { None }
    }
    fn process(&mut self,buffer:&mut Buffer,_aux:&mut AuxiliaryBuffers,_context:&mut impl ProcessContext<Self>)->ProcessStatus {
        for mut frame in buffer.iter_samples() {
            let (mut left,mut right)=(0.0f32,0.0f32);
            unsafe { doomfl_audio_pull_frame(self.sample_rate,&mut left,&mut right); }
            for (channel,sample) in frame.iter_mut().enumerate() { if channel==0 {*sample+=left;} else if channel==1 {*sample+=right;} }
        }
        ProcessStatus::Normal
    }
}

#[cfg(windows)]
mod editor;

impl ClapPlugin for DoomFl {
    const CLAP_ID:&'static str="com.danilyou666.n-doom";
    const CLAP_DESCRIPTION:Option<&'static str>=Some("Classic DOOM inside a DAW. Supported by N-Tune. TG: @n_applications");
    const CLAP_MANUAL_URL:Option<&'static str>=Some("https://t.me/n_applications");
    const CLAP_SUPPORT_URL:Option<&'static str>=Some("https://t.me/n_applications");
    const CLAP_FEATURES:&'static [ClapFeature]=&[ClapFeature::Utility];
}
impl Vst3Plugin for DoomFl {
    const VST3_CLASS_ID:[u8;16]=*b"NDOOMVST3PLUGIN!";
    const VST3_SUBCATEGORIES:&'static [Vst3SubCategory]=&[Vst3SubCategory::Fx];
}
nih_export_clap!(DoomFl);
nih_export_vst3!(DoomFl);
