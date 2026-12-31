//! The doors to `native/media.c`: every unsafe line of the media side is in this file.
//!
//! The C side keeps no state of its own. Whatever it hands out is owned by one Rust value and freed with it.
use crate::io::{Stream, lock};
use crate::sys::moved;
use std::ffi::{CString, c_char, c_int, c_void};
use std::fmt;
use std::marker::PhantomData;
use std::ops::ControlFlow;
use std::ptr::{self, NonNull};
use std::sync::{Mutex, Once};
use std::time::Duration;

/// An error number of FFmpeg.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trouble(pub i32);

impl Trouble {
    /// The file has no track of the kind that was asked for.
    pub const NO_STREAM: Trouble = Trouble(-i32::from_le_bytes([0xf8, b'S', b'T', b'R']));
    /// What was read makes no sense.
    pub const DAMAGED: Trouble = Trouble(-i32::from_le_bytes(*b"INDA"));
    /// A graphics card was given nothing it could decode, or did not take it. FFmpeg does not say more.
    pub const REFUSED: Trouble = Trouble(-1);
    /// The disk did not answer in time, which FFmpeg takes for the end of the file, or the work did not come to an end.
    pub const LATE: Trouble = Trouble(-i32::from_le_bytes([0xf8, b'L', b'A', b'T']));
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut text = [0u8; 256];
        // SAFETY: the buffer is as long as said, and the C side ends the text inside it.
        unsafe { sm_error_text(self.0, text.as_mut_ptr().cast(), text.len()) };
        f.write_str(&until_nul(&text))
    }
}

impl std::error::Error for Trouble {}

pub type Answer<T> = Result<T, Trouble>;

fn check(code: c_int) -> Answer<c_int> {
    if code < 0 { Err(Trouble(code)) } else { Ok(code) }
}

fn until_nul(text: &[u8]) -> String {
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    String::from_utf8_lossy(&text[..end]).into_owned()
}

#[repr(C)]
struct Reader {
    state: *mut c_void,
    read: extern "C" fn(*mut c_void, *mut u8, c_int) -> c_int,
    seek: extern "C" fn(*mut c_void, i64, c_int) -> i64,
}

/// What the file says about itself.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Info {
    /// Microseconds, `NONE` = unknown.
    pub duration: i64,
    pub start: i64,
    pub streams: i32,
    pub video: i32,
    pub audio: i32,
    pub tb_num: i32,
    pub tb_den: i32,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
    /// 1 H.264, 2 HEVC, 3 AV1 or VP9, 4 another known one, 0 none.
    pub codec: i32,
    pub delay: i32,
    /// A container with one time for every picture and none that jumps: 1 Matroska, 2 MP4. 0 another one.
    pub plain: i32,
    /// The pictures fill 64 x 36 without bars.
    pub wide: i32,
    /// H.264, and no other stream begins where the file does.
    pub leads: i32,
}

impl Info {
    /// Where the file begins, in microseconds.
    pub fn zero(&self) -> i64 {
        if self.start == NONE { 0 } else { self.start }
    }
}

/// No time given.
pub const NONE: i64 = i64::MIN;

/// What the container calls a key picture.
pub const KEY: i32 = 1;
/// Decoding can begin here, and every later picture is right.
pub const CLEAN: i32 = 2;
/// No other picture needs it.
pub const LONELY: i32 = 4;
/// Something the quick way does not know.
pub const ODD: i32 = 8;
/// The pictures look different from here on, or some before it get lost.
pub const CHANGE: i32 = 16;
/// Later pictures need it even when nobody needs its own.
pub const HEAD: i32 = 32;
/// The counting of the pictures begins anew.
pub const NEW: i32 = 64;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    pub pts: i64,
    pub dts: i64,
    pub duration: i64,
    pub pos: i64,
    pub size: i32,
    pub flags: i32,
    pub layer: i32,
}

#[repr(C)]
struct Ask {
    start: i64,
    length: i64,
    patience: i64,
    alive: extern "C" fn(),
    filters: *const c_char,
    formats: *const c_char,
    every: i32,
    threads: i32,
    whole: i32,
}

/// The layout of `SmShot`.
#[repr(C)]
struct RawShot {
    pixels: *const u8,
    frame: *mut RawFrame,
    size: i64,
    time: f64,
    times: i32,
}

type Take = extern "C" fn(*mut c_void, *const RawShot) -> c_int;
type First = extern "C" fn(*mut c_void, i64);

#[repr(C)]
struct RawFile(c_void);
#[repr(C)]
struct RawTrack(c_void);
#[repr(C)]
struct RawPacket(c_void);
#[repr(C)]
struct RawDecoder(c_void);
#[repr(C)]
struct RawChain(c_void);
#[repr(C)]
struct RawFrame(c_void);
#[repr(C)]
struct RawJpeg(c_void);
#[repr(C)]
struct RawCard(c_void);

// SAFETY: the functions are in `native/media.c`, and have the same form there.
unsafe extern "C" {
    fn sm_init();
    fn sm_hear(text: *mut c_char, size: usize);
    fn sm_error_text(error: c_int, text: *mut c_char, size: usize);
    fn sm_open(name: *const c_char, reader: Reader, skip: c_int, error: *mut c_int) -> *mut RawFile;
    fn sm_info(f: *const RawFile, out: *mut Info);
    fn sm_close(f: *mut RawFile);
    fn sm_seek(f: *mut RawFile, start: i64) -> c_int;
    fn sm_only(f: *mut RawFile, stream: c_int);
    fn sm_cues(f: *const RawFile, times: *mut i64, room: c_int) -> c_int;
    fn sm_index(f: *const RawFile, places: *mut i64, times: *mut i64, room: c_int) -> c_int;
    fn sm_next(f: *mut RawFile, out: *mut Facts, error: *mut c_int) -> *mut RawPacket;
    fn sm_packet_free(p: *mut RawPacket);
    fn sm_track_new(f: *const RawFile) -> *mut RawTrack;
    fn sm_track_free(t: *mut RawTrack);
    fn sm_track_for_cards(t: *const RawTrack) -> c_int;
    fn sm_card_open(adapter: c_int) -> *mut RawCard;
    fn sm_card_close(card: *mut RawCard);
    fn sm_decoder_new(t: *const RawTrack, threads: c_int, card: *mut RawCard) -> *mut RawDecoder;
    fn sm_decoder_free(d: *mut RawDecoder);
    fn sm_decoder_send(d: *mut RawDecoder, p: *const RawPacket) -> c_int;
    fn sm_decoder_receive(d: *mut RawDecoder, pts: *mut i64, duration: *mut i64) -> c_int;
    fn sm_decoder_settle(d: *mut RawDecoder, grey: c_int) -> c_int;
    fn sm_decoder_size(d: *const RawDecoder, width: *mut c_int, height: *mut c_int);
    fn sm_decoder_wide(d: *const RawDecoder) -> c_int;
    fn sm_decoder_sum(d: *const RawDecoder) -> u64;
    fn sm_decoder_plane(d: *const RawDecoder, to: *mut RawPlane) -> c_int;
    fn sm_decoder_forgive(d: *mut RawDecoder);
    fn sm_decoder_flush(d: *mut RawDecoder);
    fn sm_decoder_like_new(d: *const RawDecoder) -> c_int;
    fn sm_chain_new(filters: *const c_char, formats: *const c_char) -> *mut RawChain;
    fn sm_chain_free(k: *mut RawChain);
    fn sm_chain_pixels(k: *mut RawChain, d: *mut RawDecoder, tb_num: c_int, tb_den: c_int, to: *mut u8, size: c_int) -> c_int;
    fn sm_chain_frame(k: *mut RawChain, d: *mut RawDecoder, tb_num: c_int, tb_den: c_int, size: *mut c_int, error: *mut c_int) -> *mut RawFrame;
    fn sm_frame_free(f: *mut RawFrame);
    fn sm_jpeg_new() -> *mut RawJpeg;
    fn sm_jpeg_free(j: *mut RawJpeg);
    fn sm_jpeg_add(j: *mut RawJpeg, small: *const RawFrame, rate_num: c_int, rate_den: c_int, copy: *mut u8, room: c_int) -> c_int;
    fn sm_jpeg_pixels(j: *const RawJpeg, width: *mut c_int, height: *mut c_int) -> *const u8;
    fn sm_sound(f: *mut RawFile, start: i64, length: i64, first: First, state: *mut c_void, print: *mut *mut u32, count: *mut c_int) -> c_int;
    fn sm_sound_free(print: *mut u32);
    fn sm_window(f: *mut RawFile, ask: *const Ask, card: *mut RawCard, state: *mut c_void, take: Take) -> c_int;
}

struct Cursor {
    stream: Stream,
    at: u64,
}

extern "C" fn cursor_read(state: *mut c_void, to: *mut u8, size: c_int) -> c_int {
    // SAFETY: `state` is the cursor that `Media` keeps for as long as the file is open, and only the thread that uses the file is here.
    let cursor = unsafe { &mut *state.cast::<Cursor>() };
    let Ok(size) = usize::try_from(size) else { return -22 };
    // SAFETY: FFmpeg passes a buffer of `size` bytes.
    let to = unsafe { std::slice::from_raw_parts_mut(to, size) };
    match cursor.stream.read(cursor.at, to) {
        Ok(n) => {
            cursor.at += n as u64;
            n as c_int
        }
        Err(e) => -e.raw_os_error().filter(|&n| cfg!(unix) && n > 0).unwrap_or(5),
    }
}

extern "C" fn cursor_seek(state: *mut c_void, offset: i64, whence: c_int) -> i64 {
    // SAFETY: as in `cursor_read`.
    let cursor = unsafe { &mut *state.cast::<Cursor>() };
    let size = cursor.stream.size() as i64;
    let to = match whence {
        0 => Some(offset),
        1 => (cursor.at as i64).checked_add(offset),
        2 => size.checked_add(offset),
        0x10000 => return size,
        _ => None,
    };
    match to {
        Some(to) if to >= 0 => {
            cursor.at = to as u64;
            to
        }
        _ => -22,
    }
}

/// An open media file: packets one after the other. For one thread at a time.
pub struct Media {
    raw: NonNull<RawFile>,
    pub info: Info,
    _cursor: Box<CursorHome>,
}

/// The C side holds a pointer to the cursor while Rust owns it, so nothing here may assume to be the only one.
struct CursorHome(std::cell::UnsafeCell<Cursor>);

// SAFETY: the file is used through `&mut` only, and FFmpeg does not care which thread that is.
unsafe impl Send for Media {}

/// Does something, and gives back the error lines ffmpeg would print for it too. Only what this thread does itself is heard.
pub fn listened<T>(work: impl FnOnce() -> T) -> (T, String) {
    struct Ear;
    impl Drop for Ear {
        fn drop(&mut self) {
            // SAFETY: the C side forgets the text, which is still there.
            unsafe { sm_hear(ptr::null_mut(), 0) };
        }
    }
    let mut text = vec![0u8; 4096];
    // SAFETY: the text is only given back after the ear is gone, also when the work ends in a panic.
    unsafe { sm_hear(text.as_mut_ptr().cast(), text.len()) };
    let ear = Ear;
    let done = work();
    drop(ear);
    (done, until_nul(&text))
}

impl Media {
    /// skip: the pictures that `window` will leave out: 0 none, 1 those no other needs, 2 all but key pictures. ffmpeg is told so before it
    /// opens the file, and then it can take another place for its beginning.
    pub fn open(stream: Stream, name: &str, skip: i32) -> Answer<Media> {
        static READY: Once = Once::new();
        // SAFETY: it only tells FFmpeg where its messages go.
        READY.call_once(|| unsafe { sm_init() });
        let cursor = Box::new(CursorHome(std::cell::UnsafeCell::new(Cursor { stream, at: 0 })));
        let reader = Reader { state: cursor.0.get().cast(), read: cursor_read, seek: cursor_seek };
        let name = CString::new(name).map_err(|_| Trouble(-22))?;
        let mut error = 0;
        // SAFETY: name and error live through the call, and the cursor lives as long as the file.
        let raw = unsafe { sm_open(name.as_ptr(), reader, skip, &mut error) };
        let raw = NonNull::new(raw).ok_or(Trouble(error))?;
        let mut info = Info::default();
        // SAFETY: the file is open and `info` has the shape of the C side.
        unsafe { sm_info(raw.as_ptr(), &mut info) };
        Ok(Media { raw, info, _cursor: cursor })
    }

    /// Goes where `ffmpeg -ss` goes. Microseconds after the beginning.
    pub fn seek(&mut self, start: i64) -> Answer<()> {
        // SAFETY: the file is open.
        check(unsafe { sm_seek(self.raw.as_ptr(), start) }).map(|_| ())
    }

    /// The times of the pictures at which the index lets one begin, in units of the video. It is only known after a `seek`.
    pub fn cues(&self) -> Vec<i64> {
        // SAFETY: the file is open. No room, so nothing is written.
        let count = unsafe { sm_cues(self.raw.as_ptr(), ptr::null_mut(), 0) };
        let mut times = vec![0i64; count.max(0) as usize];
        // SAFETY: there is room for `count` numbers.
        unsafe { sm_cues(self.raw.as_ptr(), times.as_mut_ptr(), count) };
        times
    }

    /// The places the index of the file knows, in bytes, with their times in microseconds after the beginning.
    pub fn index(&self) -> Vec<(u64, i64)> {
        // SAFETY: the file is open. No room, so nothing is written.
        let count = unsafe { sm_index(self.raw.as_ptr(), ptr::null_mut(), ptr::null_mut(), 0) };
        let (mut places, mut times) = (vec![0i64; count.max(0) as usize], vec![0i64; count.max(0) as usize]);
        // SAFETY: there is room for `count` numbers in both.
        unsafe { sm_index(self.raw.as_ptr(), places.as_mut_ptr(), times.as_mut_ptr(), count) };
        places.into_iter().map(|p| p as u64).zip(times).collect()
    }

    /// Only the video from now on.
    pub fn only_video(&mut self) {
        // SAFETY: the file is open.
        unsafe { sm_only(self.raw.as_ptr(), self.info.video) }
    }

    /// The next packet of the video; `None` at the end, and where a file breaks off.
    pub fn next_packet(&mut self) -> Option<(Packet, Facts)> {
        let (mut facts, mut error) = (Facts::default(), 0);
        // SAFETY: the file is open; the packet is ours from here on.
        let raw = unsafe { sm_next(self.raw.as_ptr(), &mut facts, &mut error) };
        NonNull::new(raw).map(|raw| (Packet(raw), facts))
    }

    pub fn track(&self) -> Option<Track> {
        // SAFETY: the file is open; the copy is ours.
        NonNull::new(unsafe { sm_track_new(self.raw.as_ptr()) }).map(Track)
    }

    /// The raw Chromaprint numbers of the first sound track. Microseconds.
    pub fn sound(&mut self, start: i64, length: i64) -> Answer<Vec<u32>> {
        struct Way<'a> {
            media: &'a Media,
            until: i64,
        }
        extern "C" fn first(state: *mut c_void, place: i64) {
            // SAFETY: `state` is the value below, which outlives the call of sm_sound().
            let Way { media, until } = unsafe { &*state.cast::<Way<'_>>() };
            // SAFETY: as in `cursor_read`: this is the thread that uses the file, and FFmpeg does not read at this moment.
            let cursor = unsafe { &mut *media._cursor.0.get() };
            cursor.stream.skim(place as u64, &media.index(), *until, media.info.duration);
        }
        let (mut print, mut count) = (ptr::null_mut(), 0);
        let mut way = Way { media: self, until: start + length };
        // SAFETY: the file is open; `print` and `count` are set together.
        check(unsafe { sm_sound(self.raw.as_ptr(), start, length, first, (&raw mut way).cast(), &mut print, &mut count) })?;
        if print.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: Chromaprint gave `count` numbers at `print`, which are copied and then given back.
        unsafe {
            let own = std::slice::from_raw_parts(print, usize::try_from(count).unwrap_or(0)).to_vec();
            sm_sound_free(print);
            Ok(own)
        }
    }

    /// One window the long way, exactly as ffmpeg.exe goes through a file. take: is shown one picture after the other until it says stop.
    pub fn window(&mut self, ask: &Slow<'_>, take: &mut Take1<'_>) -> Answer<()> {
        extern "C" fn hand_over(state: *mut c_void, shot: *const RawShot) -> c_int {
            // SAFETY: `state` is the reference made below, which outlives the call of sm_window().
            let take = unsafe { &mut *state.cast::<&mut Take1<'_>>() };
            // SAFETY: the C side keeps it until this returns.
            let shot = unsafe { &*shot };
            let size = usize::try_from(shot.size).unwrap_or(0);
            let data = if shot.pixels.is_null() {
                &[]
            } else {
                // SAFETY: there are `size` bytes, and they stay until this returns.
                unsafe { std::slice::from_raw_parts(shot.pixels, size) }
            };
            let frame = NonNull::new(shot.frame).map(|raw| Frame { raw, size });
            take(Shot { data, frame, times: shot.times.max(0) as usize, time: shot.time }).is_break().into()
        }
        extern "C" fn alive() {
            moved();
        }
        let (filters, formats) = (text(ask.filters)?, text(ask.formats)?);
        let raw = Ask {
            start: ask.start.unwrap_or(-1),
            length: ask.length.unwrap_or(-1),
            patience: ask.patience.as_micros() as i64,
            alive,
            filters: filters.as_ptr(),
            formats: formats.as_ptr(),
            every: i32::from(ask.every),
            threads: ask.threads,
            whole: i32::from(ask.whole),
        };
        let mut take = take;
        // SAFETY: everything `raw` points at lives through the call, and `take` is used by this thread only.
        check(unsafe { sm_window(self.raw.as_ptr(), &raw, ptr::null_mut(), (&raw mut take).cast(), hand_over) }).map(|_| ())
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        // SAFETY: the file is open and nobody uses it after this.
        unsafe { sm_close(self.raw.as_ptr()) }
    }
}

fn text(t: &str) -> Answer<CString> {
    CString::new(t).map_err(|_| Trouble(-22))
}

/// One window for [`Media::window`]: microseconds, and the words ffmpeg uses.
pub struct Slow<'a> {
    pub start: Option<i64>,
    pub length: Option<i64>,
    /// After this time it is given up with [`Trouble::LATE`].
    pub patience: Duration,
    pub filters: &'a str,
    pub formats: &'a str,
    /// Every picture with its time instead of an even pace.
    pub every: bool,
    pub threads: i32,
    /// The pictures as they are, for [`Jpeg`], instead of their pixels.
    pub whole: bool,
}

pub struct Shot<'a> {
    pub data: &'a [u8],
    pub frame: Option<Frame>,
    /// So often it is put out.
    pub times: usize,
    /// Seconds.
    pub time: f64,
}

/// Gets the pictures of [`Media::window`].
pub type Take1<'a> = dyn FnMut(Shot<'_>) -> ControlFlow<()> + 'a;

pub struct Packet(NonNull<RawPacket>);
// SAFETY: a packet is never changed after it was read; decoders take a reference of their own.
unsafe impl Send for Packet {}
// SAFETY: as above.
unsafe impl Sync for Packet {}

impl Drop for Packet {
    fn drop(&mut self) {
        // SAFETY: ours, and freed once.
        unsafe { sm_packet_free(self.0.as_ptr()) }
    }
}

/// What decoders need to know of a video.
pub struct Track(NonNull<RawTrack>);
// SAFETY: only read after it was made.
unsafe impl Send for Track {}
// SAFETY: as above.
unsafe impl Sync for Track {}

impl Track {
    /// Do graphics cards help with it?
    pub fn is_for_cards(&self) -> bool {
        // SAFETY: the track is ours.
        unsafe { sm_track_for_cards(self.0.as_ptr()) != 0 }
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        // SAFETY: ours, and freed once.
        unsafe { sm_track_free(self.0.as_ptr()) }
    }
}

/// A graphics card that decodes.
pub struct Card {
    raw: NonNull<RawCard>,
    door: &'static Mutex<()>,
}
// SAFETY: the devices of FFmpeg are counted references with locks of their own.
unsafe impl Send for Card {}
// SAFETY: as above.
unsafe impl Sync for Card {}

impl Card {
    /// adapter: its number as DXGI counts them. vendor: the number of its maker.
    pub fn open(adapter: i32, vendor: u32) -> Option<Card> {
        // The driver of Intel destroys the memory of the program when one thread opens or closes it while another one does.
        static DOORS: [Mutex<()>; 4] = [const { Mutex::new(()) }; 4];
        let door = &DOORS[match vendor {
            0x10de => 0,
            0x1002 => 1,
            0x8086 => 2,
            _ => 3,
        }];
        let _alone = lock(door);
        // SAFETY: only a number is passed.
        NonNull::new(unsafe { sm_card_open(adapter) }).map(|raw| Card { raw, door })
    }
}

impl Drop for Card {
    fn drop(&mut self) {
        let _alone = lock(self.door);
        // SAFETY: ours, and given back once.
        unsafe { sm_card_close(self.raw.as_ptr()) }
    }
}

pub struct Decoder(NonNull<RawDecoder>);
// SAFETY: used through `&mut` only.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new(track: &Track, threads: i32, card: Option<&Card>) -> Option<Decoder> {
        // SAFETY: track and card live through the call; the C side takes its own reference of the card.
        NonNull::new(unsafe { sm_decoder_new(track.0.as_ptr(), threads, card.map_or(ptr::null_mut(), |c| c.raw.as_ptr())) }).map(Decoder)
    }

    /// `None`: nothing more comes, give out what is left.
    pub fn send(&mut self, packet: Option<&Packet>) -> Answer<()> {
        // SAFETY: the decoder is ours and the packet lives through the call.
        check(unsafe { sm_decoder_send(self.0.as_ptr(), packet.map_or(ptr::null(), |p| p.0.as_ptr().cast_const())) }).map(|_| ())
    }

    /// The time of the next picture; it stays in the decoder until the next call.
    pub fn receive(&mut self) -> Answer<Option<i64>> {
        let (mut pts, mut duration) = (NONE, 0);
        // SAFETY: the decoder is ours.
        let got = check(unsafe { sm_decoder_receive(self.0.as_ptr(), &mut pts, &mut duration) })?;
        moved();
        Ok((got == 1).then_some(pts))
    }

    /// Makes the last picture ready for the chains: into the memory, and without the lines nobody should see. grey: its colours are not
    /// needed.
    pub fn settle(&mut self, grey: bool) -> Answer<()> {
        // SAFETY: the decoder is ours.
        check(unsafe { sm_decoder_settle(self.0.as_ptr(), grey.into()) }).map(|_| ())
    }

    /// Width and height of the last picture.
    pub fn size(&self) -> (i32, i32) {
        let (mut width, mut height) = (0, 0);
        // SAFETY: the decoder is ours, and there is room for both numbers.
        unsafe { sm_decoder_size(self.0.as_ptr(), &mut width, &mut height) };
        (width, height)
    }

    /// Does the last picture fill 64 x 36 without bars?
    pub fn wide(&self) -> bool {
        // SAFETY: the decoder is ours.
        unsafe { sm_decoder_wide(self.0.as_ptr()) != 0 }
    }

    /// One number for all points of the last picture, whoever decoded it. None: the picture has a form that is not known here.
    pub fn sum(&self) -> Option<u64> {
        // SAFETY: the decoder is ours.
        Some(unsafe { sm_decoder_sum(self.0.as_ptr()) }).filter(|&sum| sum != 0)
    }

    /// The grey points of the last picture, after it was settled. None: something about it is unusual.
    pub fn plane(&self) -> Option<Plane<'_>> {
        let mut raw = RawPlane { points: ptr::null(), stride: 0, width: 0, height: 0, depth: 0, shift: 0 };
        // SAFETY: the decoder is ours, and there is room for the answer.
        if unsafe { sm_decoder_plane(self.0.as_ptr(), &mut raw) } == 0 || raw.points.is_null() || raw.width < 1 || raw.height < 1 {
            return None;
        }
        let (width, height, depth) = (raw.width as usize, raw.height as usize, raw.depth as u32);
        Some(Plane { raw, width, height, depth, decoder: PhantomData })
    }

    /// It begins in the middle of a film: until the next flush pictures from before that place may be missing, but no others.
    pub fn forgive(&mut self) {
        // SAFETY: the decoder is ours.
        unsafe { sm_decoder_forgive(self.0.as_ptr()) }
    }

    /// Forgets everything, for a new place in the file.
    pub fn flush(&mut self) {
        // SAFETY: the decoder is ours.
        unsafe { sm_decoder_flush(self.0.as_ptr()) }
    }

    /// Whether nothing of the last place is left in it after that.
    pub fn is_like_new(&self) -> bool {
        // SAFETY: the decoder is ours.
        unsafe { sm_decoder_like_new(self.0.as_ptr()) != 0 }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: ours, and freed once.
        unsafe { sm_decoder_free(self.0.as_ptr()) }
    }
}

/// The layout of `SmPlane`.
#[repr(C)]
struct RawPlane {
    points: *const u8,
    stride: i64,
    width: i32,
    height: i32,
    depth: i32,
    shift: i32,
}

/// The grey points of a picture in the memory of its decoder.
pub struct Plane<'a> {
    raw: RawPlane,
    pub width: usize,
    pub height: usize,
    /// Bits of a point.
    pub depth: u32,
    decoder: PhantomData<&'a Decoder>,
}

/// A line whose points are not numbers of 16 bits yet.
pub enum Store<'a> {
    Bytes(&'a [u8]),
    /// They stand so many bits too high.
    High(&'a [u16], i32),
}

impl Store<'_> {
    #[inline(always)]
    pub fn copy(&self, to: &mut [i16]) {
        match *self {
            Store::Bytes(from) => to.iter_mut().zip(from).for_each(|(to, &p)| *to = i16::from(p)),
            Store::High(from, shift) => to.iter_mut().zip(from).for_each(|(to, &p)| *to = (p >> shift) as i16),
        }
    }
}

impl Plane<'_> {
    /// The points of a line, or how they are stored.
    #[inline(always)]
    pub fn line(&self, y: usize) -> Result<&[i16], Store<'_>> {
        assert!(y < self.height);
        // SAFETY: the picture has this line, and nobody changes it while the decoder is borrowed.
        let begin = unsafe { self.raw.points.offset(y as isize * self.raw.stride as isize) };
        if self.depth == 8 {
            // SAFETY: a line has that many points of one byte.
            return Err(Store::Bytes(unsafe { std::slice::from_raw_parts(begin, self.width) }));
        }
        let wide = begin.cast::<u16>();
        assert!(wide.is_aligned());
        // SAFETY: a line has that many points of two bytes, and they are aligned.
        let points = unsafe { std::slice::from_raw_parts(wide, self.width) };
        if self.raw.shift != 0 {
            return Err(Store::High(points, self.raw.shift));
        }
        // SAFETY: the same points; they have 14 bits at most, so none becomes negative.
        Ok(unsafe { std::slice::from_raw_parts(points.as_ptr().cast(), points.len()) })
    }
}

/// Filters of FFmpeg that make a small picture of a big one.
pub struct Chain(NonNull<RawChain>);
// SAFETY: used through `&mut` only.
unsafe impl Send for Chain {}

impl Chain {
    pub fn new(filters: &str, formats: &str) -> Option<Chain> {
        let (filters, formats) = (CString::new(filters).ok()?, CString::new(formats).ok()?);
        // SAFETY: the C side copies both texts.
        NonNull::new(unsafe { sm_chain_new(filters.as_ptr(), formats.as_ptr()) }).map(Chain)
    }

    pub fn pixels(&mut self, decoder: &mut Decoder, tb: (i32, i32), to: &mut [u8]) -> Answer<()> {
        let size = c_int::try_from(to.len()).map_err(|_| Trouble(-22))?;
        // SAFETY: `to` has `size` bytes; chain and decoder are ours.
        check(unsafe { sm_chain_pixels(self.0.as_ptr(), decoder.0.as_ptr(), tb.0, tb.1, to.as_mut_ptr(), size) }).map(|_| ())
    }

    pub fn frame(&mut self, decoder: &mut Decoder, tb: (i32, i32)) -> Answer<Frame> {
        let (mut size, mut error) = (0, 0);
        // SAFETY: chain and decoder are ours; the picture belongs to us from here on.
        let raw = unsafe { sm_chain_frame(self.0.as_ptr(), decoder.0.as_ptr(), tb.0, tb.1, &mut size, &mut error) };
        NonNull::new(raw).map(|raw| Frame { raw, size: size.max(0) as usize }).ok_or(Trouble(error))
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        // SAFETY: ours, and freed once.
        unsafe { sm_chain_free(self.0.as_ptr()) }
    }
}

/// A small picture in the form FFmpeg has it.
pub struct Frame {
    raw: NonNull<RawFrame>,
    pub size: usize,
}
// SAFETY: only read after it was made; the JPEG encoder takes a copy that shares the pixels.
unsafe impl Send for Frame {}
// SAFETY: as above.
unsafe impl Sync for Frame {}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: ours, and freed once.
        unsafe { sm_frame_free(self.raw.as_ptr()) }
    }
}

/// Pictures through JPEG and back, as they come out of `ffmpeg ... thumb-%05d.jpg` and OpenCV.
pub struct Jpeg(NonNull<RawJpeg>);
// SAFETY: used through `&mut` only.
unsafe impl Send for Jpeg {}

impl Jpeg {
    pub fn new() -> Option<Jpeg> {
        // SAFETY: nothing is passed.
        NonNull::new(unsafe { sm_jpeg_new() }).map(Jpeg)
    }

    /// The next picture of the window. `file`: also give back the JPEG itself.
    pub fn add(&mut self, small: &Frame, rate: (i32, i32), file: Option<&mut Vec<u8>>) -> Answer<()> {
        let Some(file) = file else {
            // SAFETY: encoder and picture live through the call.
            return check(unsafe { sm_jpeg_add(self.0.as_ptr(), small.raw.as_ptr(), rate.0, rate.1, ptr::null_mut(), 0) }).map(|_| ());
        };
        file.resize(1 << 20, 0);
        // SAFETY: as above, and `file` has the room that is said.
        let size = check(unsafe { sm_jpeg_add(self.0.as_ptr(), small.raw.as_ptr(), rate.0, rate.1, file.as_mut_ptr(), file.len() as c_int) })?;
        file.truncate(size as usize);
        Ok(())
    }

    /// Blue, green, red; width; height.
    pub fn pixels(&self) -> (&[u8], usize, usize) {
        let (mut w, mut h) = (0, 0);
        // SAFETY: the pixels belong to the encoder and stay until the next picture, which needs `&mut`.
        unsafe {
            let data = sm_jpeg_pixels(self.0.as_ptr(), &mut w, &mut h);
            let (w, h) = (w.max(0) as usize, h.max(0) as usize);
            if data.is_null() { (&[], 0, 0) } else { (std::slice::from_raw_parts(data, w * h * 3), w, h) }
        }
    }
}

impl Drop for Jpeg {
    fn drop(&mut self) {
        // SAFETY: ours, and freed once.
        unsafe { sm_jpeg_free(self.0.as_ptr()) }
    }
}
