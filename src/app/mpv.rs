//! Video playback through the system's `libmpv.so.2`, loaded at run time. One thread owns
//! mpv and its software renderer and publishes the latest frame.

use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

pub const MAX_WIDTH: u32 = 960;

// From mpv's client.h and render.h.
const FORMAT_FLAG: c_int = 3;
const FORMAT_INT64: c_int = 4;
const FORMAT_DOUBLE: c_int = 5;
const EVENT_NONE: c_int = 0;
const EVENT_END_FILE: c_int = 7;
const END_FILE_ERROR: c_int = 4;
const PARAM_API_TYPE: c_int = 1;
const PARAM_SW_SIZE: c_int = 17;
const PARAM_SW_FORMAT: c_int = 18;
const PARAM_SW_STRIDE: c_int = 19;
const PARAM_SW_POINTER: c_int = 20;
const UPDATE_FRAME: u64 = 1;

type Handle = *mut c_void;
type Render = *mut c_void;

#[repr(C)]
struct Param {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    destroy: unsafe extern "C" fn(Handle),
    set_option: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    set_property: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(Handle, *const c_char, c_int, *mut c_void) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, f64) -> *const Event,
    render_create: unsafe extern "C" fn(*mut Render, Handle, *mut Param) -> c_int,
    render: unsafe extern "C" fn(Render, *mut Param) -> c_int,
    render_update: unsafe extern "C" fn(Render) -> u64,
    render_free: unsafe extern "C" fn(Render),
    _library: Library,
}

impl Api {
    fn load() -> Option<Api> {
        // SAFETY: the system's libmpv; each symbol is given the signature from its headers.
        unsafe {
            let library = Library::new("libmpv.so.2").ok()?;
            macro_rules! symbol {
                ($name:literal) => {
                    *library.get($name).ok()?
                };
            }
            Some(Api {
                create: symbol!(b"mpv_create\0"),
                initialize: symbol!(b"mpv_initialize\0"),
                destroy: symbol!(b"mpv_terminate_destroy\0"),
                set_option: symbol!(b"mpv_set_option_string\0"),
                command: symbol!(b"mpv_command\0"),
                set_property: symbol!(b"mpv_set_property_string\0"),
                get_property: symbol!(b"mpv_get_property\0"),
                wait_event: symbol!(b"mpv_wait_event\0"),
                render_create: symbol!(b"mpv_render_context_create\0"),
                render: symbol!(b"mpv_render_context_render\0"),
                render_update: symbol!(b"mpv_render_context_update\0"),
                render_free: symbol!(b"mpv_render_context_free\0"),
                _library: library,
            })
        }
    }
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(Api::load).as_ref()
}

pub fn available() -> bool {
    api().is_some()
}

#[derive(Clone, Copy, Debug)]
pub enum Cmd {
    Pause(bool),
    /// Seconds from the start.
    Seek(f64),
    /// 0 to 100.
    Volume(f64),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub error: Option<String>,
}

#[derive(Default)]
struct Shared {
    state: State,
    frame: Option<egui::ColorImage>,
}

/// One playing file. Dropping it stops the sound and ends the thread.
pub struct Engine {
    commands: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
    width: Arc<AtomicU32>,
}

impl Engine {
    /// `wake` is called whenever there is something new to draw.
    pub fn open(path: &Path, sound: bool, wake: impl Fn() + Send + 'static) -> Engine {
        let (commands, queue) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let width = Arc::new(AtomicU32::new(MAX_WIDTH));
        let (path, out, want) = (path.to_path_buf(), shared.clone(), width.clone());
        thread::spawn(move || {
            if let Err(e) = play(&path, sound, &queue, &out, &want, &wake) {
                if let Ok(mut s) = out.lock() {
                    s.state.error = Some(e);
                }
                wake();
            }
            crate::memory::release();
        });
        Engine { commands, shared, width }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.commands.send(cmd);
    }

    pub fn state(&self) -> State {
        self.shared.lock().map(|s| s.state.clone()).unwrap_or_default()
    }

    pub fn take_frame(&self) -> Option<egui::ColorImage> {
        self.shared.lock().ok()?.frame.take()
    }

    /// Screen pixels the picture occupies; frames are no wider than this or `MAX_WIDTH`.
    pub fn set_width(&self, pixels: u32) {
        self.width.store(pixels.clamp(160, MAX_WIDTH), Ordering::Relaxed);
    }
}

/// Frees the mpv handle and renderer however `play` returns.
struct Session<'a> {
    api: &'a Api,
    mpv: Handle,
    render: Render,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // SAFETY: both pointers came from mpv; the renderer must go first.
        unsafe {
            if !self.render.is_null() {
                (self.api.render_free)(self.render);
            }
            (self.api.destroy)(self.mpv);
        }
    }
}

impl Session<'_> {
    fn command(&self, words: &[&str]) -> bool {
        let owned: Vec<CString> = words.iter().filter_map(|w| CString::new(*w).ok()).collect();
        if owned.len() != words.len() {
            return false;
        }
        let mut pointers: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        pointers.push(std::ptr::null());
        // SAFETY: a null-terminated array of C strings that outlives the call.
        unsafe { (self.api.command)(self.mpv, pointers.as_ptr()) >= 0 }
    }

    fn get<T: Default>(&self, name: &CStr, format: c_int) -> Option<T> {
        let mut value = T::default();
        // SAFETY: `T` matches `format` at every call below.
        let code = unsafe { (self.api.get_property)(self.mpv, name.as_ptr(), format, (&mut value as *mut T).cast()) };
        (code >= 0).then_some(value)
    }

    fn set(&self, name: &CStr, value: &str) {
        if let Ok(value) = CString::new(value) {
            // SAFETY: two C strings.
            unsafe { (self.api.set_property)(self.mpv, name.as_ptr(), value.as_ptr()) };
        }
    }

    fn frame(&self, width: usize, height: usize, buffer: &mut Vec<u8>) -> Option<egui::ColorImage> {
        let stride: usize = (width * 4).div_ceil(64) * 64;
        buffer.resize(stride * height, 0);
        let mut size = [width as c_int, height as c_int];
        let mut stride_param = stride;
        let format = c"rgb0";
        let mut params = [
            Param { kind: PARAM_SW_SIZE, data: size.as_mut_ptr().cast() },
            Param { kind: PARAM_SW_FORMAT, data: format.as_ptr() as *mut c_void },
            Param { kind: PARAM_SW_STRIDE, data: (&mut stride_param as *mut usize).cast() },
            Param { kind: PARAM_SW_POINTER, data: buffer.as_mut_ptr().cast() },
            Param { kind: 0, data: std::ptr::null_mut() },
        ];
        // SAFETY: the buffer holds `stride * height` bytes, as the parameters say.
        if unsafe { (self.api.render)(self.render, params.as_mut_ptr()) } < 0 {
            return None;
        }
        let pixels = buffer
            .chunks_exact(stride)
            .flat_map(|row| row[..width * 4].chunks_exact(4))
            .map(|p| egui::Color32::from_rgb(p[0], p[1], p[2]))
            .collect();
        Some(egui::ColorImage { size: [width, height], pixels })
    }
}

fn play(
    path: &PathBuf,
    sound: bool,
    queue: &Receiver<Cmd>,
    shared: &Mutex<Shared>,
    want: &AtomicU32,
    wake: &dyn Fn(),
) -> Result<(), String> {
    if !path.is_file() {
        return Err("File not found.".into());
    }
    let file = path.to_str().ok_or("This file name cannot be read.")?;
    let api = api().ok_or("libmpv is not installed.")?;
    // SAFETY: plain creation; a null handle is checked.
    let mpv = unsafe { (api.create)() };
    if mpv.is_null() {
        return Err("The player could not start.".into());
    }
    let mut session = Session { api, mpv, render: std::ptr::null_mut() };
    // No user configuration or scripts, and nothing fetched from the network.
    let mut options = vec![
        (c"config", c"no"),
        (c"load-scripts", c"no"),
        (c"ytdl", c"no"),
        (c"terminal", c"no"),
        (c"osc", c"no"),
        (c"input-default-bindings", c"no"),
        (c"audio-file-auto", c"no"),
        (c"sub-auto", c"no"),
        (c"demuxer-lavf-o", c"protocol_whitelist=[file,crypto,data]"),
        (c"audio-client-name", c"NUKE"),
        (c"keep-open", c"yes"),
        (c"vo", c"libmpv"),
        // The default is a thread per core, each holding its own frames: 16 cores cost
        // twice the memory of 4, which already decode 1080p in real time.
        (c"vd-lavc-threads", c"4"),
    ];
    if !sound {
        options.push((c"ao", c"null"));
    }
    for (name, value) in options {
        // SAFETY: C strings.
        unsafe { (api.set_option)(mpv, name.as_ptr(), value.as_ptr()) };
    }
    // SAFETY: `mpv` is a fresh handle.
    if unsafe { (api.initialize)(mpv) } < 0 {
        return Err("The player could not start.".into());
    }
    let kind = c"sw";
    let mut params = [
        Param { kind: PARAM_API_TYPE, data: kind.as_ptr() as *mut c_void },
        Param { kind: 0, data: std::ptr::null_mut() },
    ];
    // SAFETY: a terminated parameter list; mpv writes the context pointer.
    if unsafe { (api.render_create)(&mut session.render, mpv, params.as_mut_ptr()) } < 0 {
        return Err("The player could not draw.".into());
    }
    if !session.command(&["loadfile", file]) {
        return Err("Could not play this file.".into());
    }
    let mut buffer = Vec::new();
    let mut drawn = (0, 0);
    let mut told = Instant::now();
    loop {
        match queue.recv_timeout(Duration::from_millis(8)) {
            Ok(Cmd::Pause(pause)) => {
                // Play at the end starts over.
                if !pause && session.get::<c_int>(c"eof-reached", FORMAT_FLAG) == Some(1) {
                    session.command(&["seek", "0", "absolute"]);
                }
                session.set(c"pause", if pause { "yes" } else { "no" });
            }
            Ok(Cmd::Seek(to)) => {
                session.command(&["seek", &to.to_string(), "absolute"]);
            }
            Ok(Cmd::Volume(v)) => session.set(c"volume", &v.to_string()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        loop {
            // SAFETY: the event is valid until the next call, and is read only here.
            let event = unsafe { &*(api.wait_event)(mpv, 0.0) };
            if event.id == EVENT_NONE {
                break;
            }
            if event.id == EVENT_END_FILE && !event.data.is_null() {
                // SAFETY: an end-file event carries this struct.
                let end = unsafe { &*event.data.cast::<EndFile>() };
                if end.reason == END_FILE_ERROR {
                    return Err("Could not play this file.".into());
                }
            }
        }
        // SAFETY: the renderer is used only on this thread.
        let new_frame = unsafe { (api.render_update)(session.render) } & UPDATE_FRAME != 0;
        let video = (
            session.get::<i64>(c"dwidth", FORMAT_INT64).unwrap_or(0).max(0) as usize,
            session.get::<i64>(c"dheight", FORMAT_INT64).unwrap_or(0).max(0) as usize,
        );
        let mut frame = None;
        if video.0 > 0 && video.1 > 0 {
            let width = (want.load(Ordering::Relaxed) as usize).min(video.0);
            let size = (width, (video.1 * width / video.0).max(1));
            if new_frame || size != drawn {
                frame = session.frame(size.0, size.1, &mut buffer);
                drawn = size;
            }
        }
        let state = State {
            pos: session.get::<f64>(c"time-pos", FORMAT_DOUBLE).unwrap_or(0.0),
            duration: session.get::<f64>(c"duration", FORMAT_DOUBLE).unwrap_or(0.0),
            paused: session.get::<c_int>(c"pause", FORMAT_FLAG) == Some(1)
                || session.get::<c_int>(c"eof-reached", FORMAT_FLAG) == Some(1),
            error: None,
        };
        let Ok(mut out) = shared.lock() else { return Ok(()) };
        let fresh = frame.is_some();
        // The clock alone is redrawn a few times a second.
        let changed = out.state.paused != state.paused
            || out.state.duration != state.duration
            || (out.state.pos != state.pos && told.elapsed() > Duration::from_millis(200));
        if fresh {
            out.frame = frame;
        }
        out.state = state;
        drop(out);
        if fresh || changed {
            told = Instant::now();
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(engine: &Engine, done: impl Fn(&Engine) -> bool) -> bool {
        (0..600).any(|_| {
            thread::sleep(Duration::from_millis(10));
            done(engine)
        })
    }

    #[test]
    fn plays_a_file_with_spaces_in_its_name() {
        let dir = std::env::temp_dir().join(nuke_desktop::board::new_id("nuke-video"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a clip é.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=10:duration=1"])
            .args(["-pix_fmt", "yuv420p"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(made.success());
        let engine = Engine::open(&path, false, || {});
        assert!(wait(&engine, |e| e.take_frame().is_some_and(|f| f.size == [320, 240])), "{:?}", engine.state());
        assert!((engine.state().duration - 1.0).abs() < 0.2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_file_reports_an_error() {
        let engine = Engine::open(Path::new("/nonexistent/x.mp4"), false, || {});
        assert!(wait(&engine, |e| e.state().error.is_some()));
    }

    #[test]
    fn a_file_that_is_not_a_video_reports_an_error() {
        let path = std::env::temp_dir().join(nuke_desktop::board::new_id("nuke-bad"));
        std::fs::write(&path, b"not a video").unwrap();
        let engine = Engine::open(&path, false, || {});
        assert!(wait(&engine, |e| e.state().error.is_some()), "{:?}", engine.state());
        let _ = std::fs::remove_file(path);
    }
}
