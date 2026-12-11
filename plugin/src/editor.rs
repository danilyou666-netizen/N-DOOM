use crate::{doomfl_copy_frame, doomfl_push_key, doomfl_push_mouse, GameRuntime, FRAME_PIXELS};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use nih_plug::prelude::*;
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use std::{any::Any, cell::RefCell, ffi::c_void, num::NonZeroIsize, rc::{Rc, Weak}, sync::Arc};
use wry::{dpi::{PhysicalPosition, PhysicalSize}, Rect, WebContext, WebView, WebViewBuilder};

const WIDTH: u32 = 960;
const HEIGHT: u32 = 640;

struct ParentHandle(*mut c_void);
impl HasWindowHandle for ParentHandle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let hwnd = NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(hwnd))) })
    }
}
fn bounds() -> Rect {
    Rect { position: PhysicalPosition::new(0, 0).into(), size: PhysicalSize::new(WIDTH, HEIGHT).into() }
}

const GAME_HTML: &str = r#"<!doctype html><meta charset="utf-8">
<style>
*{box-sizing:border-box}html,body{margin:0;width:100%;height:100%;overflow:hidden;background:#101010;color:#ddd;font:13px Segoe UI,sans-serif}
body{display:flex;flex-direction:column}header{height:34px;flex:none;display:flex;align-items:center;padding:0 12px;background:#202020;border-bottom:1px solid #333;gap:12px}
#status{color:#999}main{flex:1;min-height:0;display:flex;align-items:center;justify-content:center;background:#080808}
canvas{display:block;width:100%;height:100%;object-fit:contain;outline:none;image-rendering:pixelated}
footer{height:30px;flex:none;display:flex;align-items:center;justify-content:center;color:#888;background:#202020}
</style>
<header><b>N-DOOM</b><span id="status">Freedoom · Click game to capture keyboard and mouse</span></header>
<main><canvas id="game" width="640" height="400" tabindex="0"></canvas></main>
<footer>WASD / Arrows · Ctrl / Space · Enter · Esc · Click to capture mouse · Esc releases mouse</footer>
<script>
const c=document.getElementById('game'),ctx=c.getContext('2d',{alpha:false});
const keys={ArrowUp:173,ArrowDown:175,ArrowLeft:172,ArrowRight:174,Escape:27,Enter:13,Tab:9,Space:162,ControlLeft:163,ControlRight:163,ShiftLeft:182,ShiftRight:182,KeyW:119,KeyA:97,KeyS:115,KeyD:100,KeyE:101,KeyQ:113,KeyF:102,KeyR:114};
const held=new Set();
function key(code,down){if(keys[code]!==undefined)window.ipc.postMessage('key:'+keys[code]+':'+(down?1:0))}
c.addEventListener('keydown',e=>{e.preventDefault();if(!held.has(e.code)){held.add(e.code);key(e.code,true)}});
c.addEventListener('keyup',e=>{e.preventDefault();held.delete(e.code);key(e.code,false)});
window.addEventListener('blur',()=>{for(const k of held)key(k,false);held.clear()});
c.addEventListener('mousedown',e=>{c.focus();window.ipc.postMessage('button:'+(e.button===0?1:e.button===2?2:4)+':1');try{c.requestPointerLock()}catch(_){}});
window.addEventListener('mouseup',e=>window.ipc.postMessage('button:'+(e.button===0?1:e.button===2?2:4)+':0'));
c.addEventListener('contextmenu',e=>e.preventDefault());
c.addEventListener('mousemove',e=>{if(document.pointerLockElement===c)window.ipc.postMessage('mouse:'+Math.round(e.movementX)+':'+Math.round(e.movementY))});
document.addEventListener('pointerlockchange',()=>{document.getElementById('status').textContent=document.pointerLockElement===c?'Mouse captured · Esc releases it':'Click game to capture keyboard and mouse'});
document.addEventListener('keydown',e=>{if(e.key==='Escape'&&document.pointerLockElement===c){document.exitPointerLock();e.preventDefault()}});
function drawFrame(b64){const raw=atob(b64),data=new Uint8ClampedArray(raw.length);for(let i=0;i<raw.length;i++)data[i]=raw.charCodeAt(i);ctx.putImageData(new ImageData(data,640,400),0,0)}
setInterval(()=>window.ipc.postMessage('frame'),50);
c.addEventListener('click',()=>c.focus());
</script>"#;

struct Views { _view: Rc<WebView>, _context: WebContext }
struct EditorHandle { _views: Option<Views>, runtime: Arc<GameRuntime> }
unsafe impl Send for EditorHandle {}
impl Drop for EditorHandle { fn drop(&mut self) { self.runtime.stop_and_join(); } }

fn build(hwnd: *mut c_void) -> Result<Views, Box<dyn std::error::Error>> {
    let parent = ParentHandle(hwnd);
    let mut context = WebContext::new(None);
    let slot: Rc<RefCell<Weak<WebView>>> = Rc::new(RefCell::new(Weak::new()));
    let slot_ipc = slot.clone();
    let view = Rc::new(WebViewBuilder::with_web_context(&mut context)
        .with_bounds(bounds())
        .with_html(GAME_HTML)
        .with_ipc_handler(move |request| {
            let message = request.body();
            if let Some(rest) = message.strip_prefix("key:") {
                let mut p = rest.split(':');
                if let (Some(k),Some(d))=(p.next(),p.next()) { if let (Ok(k),Ok(d))=(k.parse::<u8>(),d.parse::<i32>()) { unsafe { doomfl_push_key(k,d); } } }
            } else if let Some(rest) = message.strip_prefix("button:") {
                let mut p=rest.split(':');
                if let (Some(b),Some(d))=(p.next(),p.next()) { if let (Ok(b),Ok(d))=(b.parse::<i32>(),d.parse::<i32>()) { unsafe { doomfl_push_mouse(0,0,if d!=0 {b}else{0}); } } }
            } else if let Some(rest) = message.strip_prefix("mouse:") {
                let mut p=rest.split(':');
                if let (Some(x),Some(y))=(p.next(),p.next()) { if let (Ok(x),Ok(y))=(x.parse::<i32>(),y.parse::<i32>()) { unsafe { doomfl_push_mouse(x,y,0); } } }
            } else if message == "frame" {
                if let Some(view)=slot_ipc.borrow().upgrade() {
                    let mut pixels=vec![0u32;FRAME_PIXELS];
                    unsafe { doomfl_copy_frame(pixels.as_mut_ptr(),pixels.len()); }
                    let mut rgba=Vec::with_capacity(FRAME_PIXELS*4);
                    for px in pixels { rgba.extend_from_slice(&[((px>>16)&255) as u8,((px>>8)&255) as u8,(px&255) as u8,255]); }
                    let encoded=STANDARD.encode(rgba);
                    let _=view.evaluate_script(&format!("drawFrame('{}')",encoded));
                }
            }
        }).build_as_child(&parent)?);
    *slot.borrow_mut()=Rc::downgrade(&view);
    Ok(Views{_view:view,_context:context})
}

pub struct DoomEditor { pub runtime: Arc<GameRuntime>, pub wad_path: Option<String> }
impl Editor for DoomEditor {
    fn spawn(&self,parent:ParentWindowHandle,_context:Arc<dyn GuiContext>)->Box<dyn Any+Send>{
        let ParentWindowHandle::Win32Hwnd(hwnd)=parent else { return Box::new(EditorHandle{_views:None,runtime:self.runtime.clone()}); };
        if let Some(path)=self.wad_path.clone(){if let Err(e)=self.runtime.start(path){nih_error!("N-DOOM engine startup failed: {e}");}}
        match build(hwnd){
            Ok(views)=>Box::new(EditorHandle{_views:Some(views),runtime:self.runtime.clone()}),
            Err(e)=>{nih_error!("N-DOOM WebView2 child failed: {e}");self.runtime.stop_and_join();Box::new(EditorHandle{_views:None,runtime:self.runtime.clone()})}
        }
    }
    fn size(&self)->(u32,u32){(WIDTH,HEIGHT)}
    fn set_scale_factor(&self,_factor:f32)->bool{false}
    fn param_value_changed(&self,_id:&str,_normalized_value:f32){}
    fn param_modulation_changed(&self,_id:&str,_modulation_offset:f32){}
    fn param_values_changed(&self){}
}
