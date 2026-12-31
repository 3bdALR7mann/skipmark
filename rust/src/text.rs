//! The doors to `native/text.c`: the text model on a graphics card or on the processor.
use std::ffi::{c_char, c_int, c_void};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;

#[repr(C)]
struct RawText(c_void);
#[repr(C)]
struct RawModel(c_void);

#[repr(C)]
#[derive(Clone, Copy)]
struct RawAdapter {
    memory: u64,
    number: i32,
    vendor: u32,
    name: [u8; 256],
}

#[cfg(windows)]
type SystemChar = u16;
#[cfg(not(windows))]
type SystemChar = c_char;

// SAFETY: the functions are in `native/text.c`, and have the same form there.
unsafe extern "C" {
    fn sm_text_open(library: *const SystemChar, error: *mut c_char, room: usize) -> *mut RawText;
    fn sm_text_close(t: *mut RawText);
    fn sm_model_new(
        t: *const RawText,
        model: *const c_void,
        length: usize,
        adapter: c_int,
        alone: c_int,
        threads: c_int,
        size: *const i64,
        error: *mut c_char,
        room: usize,
    ) -> *mut RawModel;
    fn sm_model_free(m: *mut RawModel);
    fn sm_model_run(m: *const RawModel, from: *const f32, n: i64, h: i64, w: i64, to: *mut f32, error: *mut c_char, room: usize) -> c_int;
    fn sm_text_thread();
    fn sm_adapters(to: *mut RawAdapter, room: c_int) -> c_int;
}

/// What the C side wrote about an error.
struct Said([u8; 1024]);

impl Said {
    fn new() -> Said {
        Said([0; 1024])
    }

    fn room(&mut self) -> (*mut c_char, usize) {
        (self.0.as_mut_ptr().cast(), self.0.len())
    }

    fn text(&self) -> String {
        let end = self.0.iter().position(|&b| b == 0).unwrap_or(self.0.len());
        String::from_utf8_lossy(&self.0[..end]).trim().to_owned()
    }
}

/// ONNX Runtime.
struct Library(NonNull<RawText>);
// SAFETY: ONNX Runtime allows its environment to be used from every thread.
unsafe impl Send for Library {}
// SAFETY: as above.
unsafe impl Sync for Library {}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: ours, and closed once; every session holds a count of it.
        unsafe { sm_text_close(self.0.as_ptr()) }
    }
}

/// Where a session runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    /// The processor, with so many threads.
    Processor(usize),
    /// The graphics card with this number.
    Card(i32),
    /// The same without the ready-made parts its driver has for models ("metacommands"). They are quicker, but wrong on some cards.
    CardAlone(i32),
}

#[derive(Clone)]
pub struct Runtime(Arc<Library>);

impl Runtime {
    /// path: the library itself, with its folder.
    pub fn open(path: &Path) -> Result<Runtime, String> {
        #[cfg(windows)]
        let name = crate::sys::win::wide(path);
        #[cfg(not(windows))]
        let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
        let mut said = Said::new();
        let (error, room) = said.room();
        // SAFETY: the name ends with a zero, and both live through the call.
        let raw = unsafe { sm_text_open(name.as_ptr(), error, room) };
        NonNull::new(raw).map(|raw| Runtime(Arc::new(Library(raw)))).ok_or_else(|| said.text())
    }

    /// size: pictures, height, width; 0 = any.
    pub fn session(&self, model: &[u8], on: On, size: [i64; 3]) -> Result<Session, String> {
        let mut said = Said::new();
        let (error, room) = said.room();
        let (adapter, alone, threads) = match on {
            On::Processor(threads) => (-1, 0, threads as c_int),
            On::Card(number) => (number, 0, 1),
            On::CardAlone(number) => (number, 1, 1),
        };
        let (text, data) = (self.0.0.as_ptr(), model.as_ptr().cast());
        // SAFETY: everything lives through the call, and ONNX Runtime keeps nothing of it.
        let raw = unsafe { sm_model_new(text, data, model.len(), adapter, alone, threads, size.as_ptr(), error, room) };
        NonNull::new(raw).map(|raw| Session { raw, _library: self.0.clone() }).ok_or_else(|| said.text())
    }
}

/// The model, ready to run.
pub struct Session {
    raw: NonNull<RawModel>,
    _library: Arc<Library>,
}
// SAFETY: a session may move between threads; it is used by one at a time.
unsafe impl Send for Session {}

impl Session {
    /// from: pictures of 3 x height x width numbers. to: height / 4 x width / 4 scores for each.
    pub fn run(&mut self, from: &[f32], (n, h, w): (usize, usize, usize), to: &mut [f32]) -> Result<(), String> {
        assert!(from.len() == n * 3 * h * w && to.len() == n * (h / 4) * (w / 4), "the sizes fit");
        let mut said = Said::new();
        let (error, room) = said.room();
        // SAFETY: both blocks are as long as the sizes say, which was just looked at.
        match unsafe { sm_model_run(self.raw.as_ptr(), from.as_ptr(), n as i64, h as i64, w as i64, to.as_mut_ptr(), error, room) } {
            0 => Ok(()),
            _ => Err(said.text()),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: ours, and freed once, before the library.
        unsafe { sm_model_free(self.raw.as_ptr()) }
    }
}

/// To be called once by the thread that uses a graphics card.
pub fn prepare_thread() {
    // SAFETY: nothing is passed.
    unsafe { sm_text_thread() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub number: i32,
    pub name: String,
    pub vendor: u32,
    /// Bytes of its own.
    pub memory: u64,
}

impl Adapter {
    /// Part of the processor: it works with the memory of the computer.
    pub fn is_built_in(&self) -> bool {
        self.memory < 900 << 20
    }
}

/// The graphics cards of this computer, the one with the most memory first. SKIPMARK_DEVICE=cpu leaves them all alone, and with a part of
/// a name only the cards that have it are used.
pub fn adapters() -> Vec<Adapter> {
    let asked = std::env::var("SKIPMARK_DEVICE").unwrap_or_default().to_lowercase();
    if asked == "cpu" {
        return Vec::new();
    }
    let mut raw = [RawAdapter { memory: 0, number: 0, vendor: 0, name: [0; 256] }; 16];
    // SAFETY: there is room for as many as said.
    let n = unsafe { sm_adapters(raw.as_mut_ptr(), raw.len() as c_int) };
    let named = |a: &RawAdapter| {
        let end = a.name.iter().position(|&b| b == 0).unwrap_or(a.name.len());
        Adapter { number: a.number, name: String::from_utf8_lossy(&a.name[..end]).trim().to_owned(), vendor: a.vendor, memory: a.memory }
    };
    let mut all: Vec<Adapter> = raw[..usize::try_from(n).unwrap_or(0)].iter().map(named).collect();
    let is_asked = |a: &Adapter| a.name.to_lowercase().contains(&asked);
    if all.iter().any(is_asked) {
        all.retain(is_asked);
    }
    all.sort_by_key(|a| std::cmp::Reverse(a.memory));
    all
}
