//! Pictures of a video file, as `ffmpeg -ss S -t L -i file -vf fps=F,scale=...` gives them, only much faster.
//!
//! The times of the pictures are known from the packets alone, so it is known in advance which pictures a window is made of. The file is
//! read once for all windows that lie together, and every stretch between two clean key pictures is decoded by a task of its own. The
//! detectors come back to a place again and again, each time at another pace: whoever decodes a stretch for small grey pictures makes
//! them of everything in it, and nobody has to decode it a second time. Files with anything unusual go the long way: one step after the
//! other, as ffmpeg.exe does it.
use crate::cards::Fit;
use crate::crew;
use crate::ffi::{self, Chain, Decoder, Facts, Info, Jpeg, Media, NONE, Packet, Shot, Slow, Track, Trouble};
use crate::grey::Greys;
use crate::io::{Blocks, Rank, UNREADABLE, lock};
use crate::pick::{Picker, Ratio, rescale};
use crate::picture::{Picture, Pictures, Shape, Window, waiting_colour};
use crate::pool::{self, Hand, Order};
use crate::power::{self, room};
use crate::sys::{reason, survive};
use crate::times::{Cues, Row, Times};
use crate::walk::{Line, Walk};
use std::collections::{HashMap, VecDeque};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

/// Which way the windows of this process went, for the measurements. So many pictures were decoded by the processor and by cards.
pub static QUICK: AtomicU64 = AtomicU64::new(0);
pub static LONG: AtomicU64 = AtomicU64::new(0);
pub static DECODED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

const MICRO: Ratio = (1, 1_000_000);
/// So many places of one film are read at the same time.
const READERS: usize = 3;
/// More bytes than this nobody means with one window. The times of the file have a hole of a day or more, and ffmpeg fills it with a
/// million copies of one picture: the first detectors waited for some minutes, and gave up.
const ENDLESS: usize = 1 << 30;
/// The shapes without colours.
pub const GREY: u8 = Shape::Tiny.bit() | Shape::TinyBars.bit() | Shape::SmallBars.bit();

/// Bytes of packets of one film in memory before its readers wait for the decoders.
fn load() -> usize {
    room(256, 128 << 20)
}

/// Bytes of colour pictures in memory before those nobody has asked for yet are left out.
fn colour() -> usize {
    room(64, 320 << 20)
}

/// What became of a question.
pub enum Ask {
    /// The packets around it are not read yet.
    Waiting,
    /// These pictures, each so many times.
    Picked(Arc<[(i64, u32)]>),
    /// Has to go the long way.
    Unusual,
    Working,
    Slow(Result<Pictures, Trouble>),
}

/// What a reader is sent for.
pub enum What {
    /// The pictures of a window. Which ones they are is not known yet.
    Window(Window),
    /// The pictures of these times.
    Pictures(Shape, Vec<i64>),
}

pub struct Errand {
    /// Microseconds after the beginning.
    pub low: i64,
    pub high: i64,
    pub what: What,
    /// Somebody waits for it.
    pub urgent: bool,
}

/// What is to be made of one picture. The shapes are bits.
#[derive(Clone, Copy, Default)]
pub struct Need {
    pub shapes: u8,
    /// Those of them that somebody waits for.
    pub asked: u8,
}

impl Need {
    pub fn add(&mut self, shape: Shape, urgent: bool) {
        self.shapes |= shape.bit();
        self.asked |= if urgent { shape.bit() } else { 0 };
    }

    pub fn join(&mut self, other: Need) {
        self.shapes |= other.shapes;
        self.asked |= other.asked;
    }

    pub fn each(self) -> impl Iterator<Item = Shape> {
        Shape::ALL.into_iter().filter(move |s| self.shapes & s.bit() != 0)
    }
}

pub struct Piece {
    pub packet: Packet,
    pub facts: Facts,
}

/// A stretch to decode, and what to make of its pictures.
pub struct Job {
    pub pieces: Vec<Arc<Piece>>,
    pub needs: HashMap<i64, Need>,
}

impl Job {
    /// Does it begin with a key picture of H.264 after which the counting of the pictures goes on? Then its pictures speak of others from
    /// before it.
    fn is_open(&self) -> bool {
        self.pieces.first().is_some_and(|p| p.facts.flags & ffi::NEW == 0)
    }
}

#[derive(Default)]
pub struct State {
    pub asks: HashMap<Window, Ask>,
    /// The urgent ones come first.
    waiting: VecDeque<Errand>,
    readers: usize,
    /// So many threads wait for pictures.
    waits: usize,
    pub times: Times,
    /// Some of its pictures are in layers.
    pub layered: bool,
    /// Nothing: it is on its way. One that is not here has to be sent for.
    pub pictures: HashMap<(i64, Shape), Option<Arc<Picture>>>,
    /// Bytes of packets that wait for a decoder.
    load: usize,
    /// What is on its way is not needed any more.
    stop: bool,
    /// A reader ran into a mistake of this program: from now on everything goes the long way.
    given_up: bool,
}

/// Is shown every colour picture as soon as it is there.
type Seen = Box<dyn Fn(&Arc<Picture>) + Send + Sync>;

pub struct Inner {
    id: u64,
    name: String,
    pub source: Arc<Blocks>,
    seen: Seen,
    pub info: Info,
    track: Option<Track>,
    quick: bool,
    /// To ffmpeg it begins elsewhere when the pictures that no other needs are left out: those windows go the long way.
    shifted: bool,
    /// The times at which the index of a Matroska file lets one begin.
    cues: OnceLock<Arc<[i64]>>,
    /// Open files that no reader uses at the moment.
    homes: Mutex<Vec<Media>>,
    /// Filters that no task uses at the moment.
    tools: Mutex<Vec<Tools>>,
    /// Graphics cards can help.
    fit: Option<Arc<Fit>>,
    pub state: Mutex<State>,
    pub change: Condvar,
}

/// An open video file. Many threads may ask for windows at once.
pub struct Film {
    inner: Arc<Inner>,
}

/// Should be there but cannot be decoded the quick way.
pub fn lost() -> Arc<Picture> {
    Arc::new(Picture::Lost)
}

impl Film {
    /// From now on everything goes the long way.
    pub fn give_up(&self) {
        self.inner.give_up(&mut lock(&self.inner.state));
    }

    /// The error is what ffprobe would print. seen: is shown every colour picture as soon as it is there.
    pub fn open(path: &Path, seen: impl Fn(&Arc<Picture>) + Send + Sync + 'static) -> Result<Film, String> {
        let name = path.to_string_lossy().into_owned();
        let source = Blocks::open(path).map_err(|e| format!("{name}: {}", reason(&e).1))?;
        static NUMBER: AtomicU64 = AtomicU64::new(1);
        let (media, said) = ffi::listened(|| Media::open(source.stream(Rank::Pictures, None), &name, 0));
        // What FFmpeg says then is about a damaged file.
        let why = |e| if source.is_faulty() { format!("{name}: {UNREADABLE}") } else { format!("{said}{name}: {e}") };
        let media = media.map_err(why)?;
        let (info, track) = (media.info, media.track());
        let quick = info.plain != 0 && (1..=3).contains(&info.codec) && track.is_some();
        let other = |media: Media| media.info.start != info.start;
        let shifted = quick && info.leads != 0 && Media::open(source.stream(Rank::Pictures, None), &name, 1).is_ok_and(other);
        let id = NUMBER.fetch_add(1, Ordering::Relaxed);
        let fit = (quick && track.as_ref().is_some_and(Track::is_for_cards)).then(Arc::default);
        let (homes, tools, state, change) = (Mutex::new(vec![media]), Mutex::default(), Mutex::default(), Condvar::new());
        let (seen, cues) = (Box::new(seen), OnceLock::new());
        Ok(Film { inner: Arc::new(Inner { id, name, source, seen, info, track, quick, shifted, cues, homes, tools, fit, state, change }) })
    }

    pub fn info(&self) -> &Info {
        &self.inner.info
    }

    /// These windows will be asked for: have them ready.
    pub fn expect(&self, windows: &[Window]) {
        let mut state = lock(&self.inner.state);
        windows.iter().for_each(|&w| self.inner.ask(&mut state, w, false));
        self.inner.start_reading(&mut state);
    }

    /// The pictures of a window, in order. Waits until they are there.
    pub fn frames(&self, window: Window) -> Result<Pictures, Trouble> {
        let mut all = Vec::new();
        self.watch(window, |picture| match picture {
            Some(picture) => all.push(picture.clone()),
            None => all.clear(),
        })?;
        Ok(all)
    }

    /// Shows the pictures of a window in order, each one as soon as it is there. None: forget them, they come again another way.
    pub fn watch(&self, window: Window, mut show: impl FnMut(Option<&Arc<Picture>>)) -> Result<(), Trouble> {
        let inner = &self.inner;
        let mut state = lock(&inner.state);
        inner.ask(&mut state, window, true);
        inner.start_reading(&mut state);
        let (mut next, mut hurried) = (0, false);
        loop {
            let (ready, rest) = inner.collect(&mut state, window, &mut next);
            if ready.is_empty() && rest == Rest::Coming {
                if !std::mem::replace(&mut hurried, true) {
                    pool::hurry(inner.id);
                }
                state.waits += 1;
                state = inner.wait(state);
                state.waits -= 1;
                continue;
            }
            drop(state);
            if matches!(rest, Rest::Again | Rest::Here) {
                show(None);
            }
            ready.iter().for_each(|p| show(Some(p)));
            inner.in_time()?;
            match rest {
                Rest::Nothing => return Ok(()),
                Rest::Trouble(e) => return Err(e),
                Rest::Coming | Rest::Again => state = lock(&inner.state),
                Rest::Here => {
                    let mut each = |picture: Arc<Picture>, times: usize| {
                        (0..times).for_each(|_| show(Some(&picture)));
                        ControlFlow::Continue(())
                    };
                    survive(|| inner.long_way_of(window, &mut each)).unwrap_or(Err(Trouble(-1)))?;
                    return inner.in_time();
                }
            }
        }
    }

    /// The key pictures of the first `seconds` with their times, 64x36 grey with black bars: quick, because nothing between them is
    /// decoded.
    pub fn key_pictures(&self, seconds: i64) -> Result<Vec<(f64, Arc<Picture>)>, Trouble> {
        const SHAPE: Shape = Shape::TinyBars;
        let inner = &self.inner;
        if inner.quick
            && inner.info.codec < 3
            && !lock(&inner.state).given_up
            && let Some(found) = inner.read_keys(seconds)
        {
            let mut state = lock(&inner.state);
            loop {
                let there = |&(pts, _): &(i64, f64)| state.pictures.get(&(pts, SHAPE)).cloned().unwrap_or_else(|| Some(lost()));
                if let Some(all) = found.iter().map(there).collect::<Option<Vec<_>>>() {
                    if all.iter().any(|p| matches!(**p, Picture::Lost)) {
                        break;
                    }
                    inner.in_time()?;
                    return Ok(found.iter().map(|f| f.1).zip(all).collect());
                }
                state = inner.wait(state);
            }
        }
        LONG.fetch_add(1, Ordering::Relaxed);
        let mut media = inner.open(Rank::Pictures, Some(seconds), 2)?;
        let filters = SHAPE.filters();
        let ask = Slow {
            start: None,
            length: Some(seconds * 1_000_000),
            patience: power::patience(Duration::from_secs(300)),
            filters: &filters,
            formats: SHAPE.formats(),
            every: true,
            threads: power::own_threads(),
            whole: false,
        };
        let mut all = Vec::new();
        media.window(&ask, &mut |shot: Shot<'_>| {
            if !shot.time.is_nan() {
                all.push((six_digits(shot.time), Arc::new(Picture::Grey(shot.data.into()))));
            }
            ControlFlow::Continue(())
        })?;
        inner.in_time()?;
        Ok(all)
    }

    /// Was there a part of the file that could not be read? To whoever looked at it the film ended there.
    pub fn is_faulty(&self) -> bool {
        self.inner.source.is_faulty()
    }

    /// The first place of the file that could not be read.
    pub fn bad_place(&self) -> Option<u64> {
        self.inner.source.bad_place()
    }

    /// Gives back all pictures of this shape.
    pub fn forget(&self, shape: Shape) {
        let mut state = lock(&self.inner.state);
        state.asks.retain(|w, _| w.shape != shape);
        state.pictures.retain(|p, _| p.1 != shape);
    }

    /// The bytes its pictures of this shape take.
    pub fn weight(&self, shape: Shape) -> usize {
        lock(&self.inner.state).pictures.keys().filter(|p| p.1 == shape).count() * shape.size()
    }

    /// Nobody waits for anything of it now: closes the file, and gives back all but the small pictures, which the next episodes of the
    /// season are compared with. The next question opens it again. True: a part of it could not be read, so nothing that is known of it
    /// can be trusted.
    pub fn rest(&self) -> bool {
        let mut state = lock(&self.inner.state);
        state.stop = true;
        state.waiting.clear();
        self.inner.change.notify_all();
        while state.readers > 0 || state.load > 0 {
            state = self.inner.wait(state);
        }
        state.asks.clear();
        state.pictures.retain(|_, p| matches!(p.as_deref(), Some(Picture::Grey(_))));
        state.stop = false;
        lock(&self.inner.homes).clear();
        lock(&self.inner.tools).clear();
        drop(state);
        self.inner.change.notify_all();
        self.inner.source.rest()
    }

    /// The raw sound print of the first sound track, whole seconds. With the error lines ffmpeg would print.
    pub fn sound(&self, start: i64, seconds: i64, rank: Rank) -> (Result<Vec<u32>, Trouble>, String) {
        ffi::listened(|| {
            let sound = self.inner.open(rank, Some(start + seconds), 0)?.sound(start * 1_000_000, seconds * 1_000_000);
            self.inner.in_time()?;
            sound
        })
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        let mut state = lock(&self.inner.state);
        state.stop = true;
        state.waiting.clear();
        drop(state);
        self.inner.change.notify_all();
    }
}

/// The number as ffmpeg prints times (`%.6g`): the detectors were made with these.
fn six_digits(x: f64) -> f64 {
    format!("{x:.5e}").parse().unwrap_or(x)
}

/// What is still to come of a window.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rest {
    Coming,
    Nothing,
    /// All of it once more.
    Again,
    /// Whoever asks has to go the long way.
    Here,
    Trouble(Trouble),
}

/// So long the first engine waited for ffmpeg.
fn patience(window: Window) -> Duration {
    power::patience(window.length.map_or(Duration::from_secs(900), |l| Duration::from_secs(120) + 3 * Duration::from_micros(l.max(0) as u64)))
}

fn is_endless(shape: Shape, pictures: usize) -> bool {
    shape != Shape::Jpeg && pictures > ENDLESS / shape.size()
}

#[derive(Default)]
pub struct Tools {
    chains: [Option<Chain>; 5],
    greys: Greys,
}

/// Pictures that are ready, and the places of those that were left out.
type Made = Vec<((i64, Shape), Option<Arc<Picture>>)>;

impl Inner {
    /// A new way through the file, that will probably end at this second. skip: what is left out, see [`Media::open`].
    fn open(&self, rank: Rank, end: Option<i64>, skip: i32) -> Result<Media, Trouble> {
        let share = end.filter(|_| self.info.duration > 0).map(|end| end as f64 * 1e6 / self.info.duration as f64);
        Media::open(self.source.stream(rank, share), &self.name, skip)
    }

    /// What was read is worth nothing when the disk went away in the meantime.
    fn in_time(&self) -> Result<(), Trouble> {
        if self.source.is_late() { Err(Trouble::LATE) } else { Ok(()) }
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.change.wait(state).unwrap_or_else(PoisonError::into_inner)
    }

    fn tb(&self) -> Ratio {
        (i64::from(self.info.tb_num), i64::from(self.info.tb_den))
    }

    /// The microseconds after the beginning at which a picture is shown.
    pub fn after(&self, pts: i64) -> i64 {
        rescale(pts, self.tb(), MICRO).saturating_sub(self.info.zero())
    }

    pub fn picker(&self, w: &Window) -> Picker {
        Picker::new(w.start, w.length, self.info.zero(), self.tb(), w.fps, self.info.streams == 1)
    }

    /// The shape under which a picture is kept: without bars both tiny ones are the same.
    pub fn stored(&self, shape: Shape) -> Shape {
        if shape == Shape::Tiny && self.info.wide != 0 { Shape::TinyBars } else { shape }
    }

    /// The grey shapes that somebody will want of the pictures around this place too. Only the opening is looked at closely.
    pub fn along(&self, pts: i64) -> u8 {
        let opening = self.after(pts) < self.info.duration / 2;
        self.stored(Shape::Tiny).bit() | Shape::TinyBars.bit() | if opening { Shape::SmallBars.bit() } else { 0 }
    }

    /// Finds out which pictures a window is made of, and sends for those that are not there.
    fn ask(&self, state: &mut State, window: Window, urgent: bool) {
        match state.asks.get(&window) {
            Some(Ask::Waiting) if urgent => {
                let same = |e: &Errand| matches!(e.what, What::Window(w) if w == window);
                if let Some(k) = state.waiting.iter().position(same)
                    && let Some(errand) = state.waiting.remove(k)
                {
                    self.send(state, Errand { urgent, ..errand });
                }
            }
            Some(_) => {}
            None if !self.quick || state.given_up || (self.shifted && window.shape == Shape::Jpeg) => {
                state.asks.insert(window, Ask::Unusual);
            }
            None => {
                if !self.answer(state, window, urgent) {
                    state.asks.insert(window, Ask::Waiting);
                    let high = window.length.map_or(i64::MAX / 4, |l| window.start + l);
                    self.send(state, Errand { low: window.start, high, what: What::Window(window), urgent });
                }
            }
        }
    }

    /// When the times of all pictures of a window are known, only the pictures themselves have to be sent for.
    fn answer(&self, state: &mut State, window: Window, urgent: bool) -> bool {
        let (jpeg, mut picker) = (window.shape == Shape::Jpeg, self.picker(&window));
        if (jpeg && state.layered) || !state.times.pick(&mut picker, jpeg) {
            return false;
        }
        if state.times.is_unusual(&picker) {
            state.asks.insert(window, Ask::Unusual);
            return true;
        }
        self.order(state, window.shape, picker.picked.iter().map(|p| p.0), urgent);
        state.asks.insert(window, Ask::Picked(picker.picked.into()));
        true
    }

    /// Sends for those of the pictures that are neither there nor on their way.
    fn order(&self, state: &mut State, shape: Shape, times: impl Iterator<Item = i64>, urgent: bool) {
        const NEAR: i64 = 2_000_000;
        let shape = self.stored(shape);
        let missing: Vec<i64> = times.filter(|&t| !state.pictures.contains_key(&(t, shape))).collect();
        for part in missing.chunk_by(|&a, &b| self.after(b).saturating_sub(self.after(a)) < NEAR) {
            state.pictures.extend(part.iter().map(|&t| ((t, shape), None)));
            let (low, high) = (self.after(part[0]), self.after(part[part.len() - 1]));
            self.send(state, Errand { low, high, what: What::Pictures(shape, part.to_vec()), urgent });
        }
    }

    fn send(&self, state: &mut State, errand: Errand) {
        let place = if errand.urgent { state.waiting.iter().take_while(|e| e.urgent).count() } else { state.waiting.len() };
        state.waiting.insert(place, errand);
    }

    fn start_reading(self: &Arc<Self>, state: &mut State) {
        for _ in state.readers..READERS.min(state.readers + state.waiting.len()) {
            let own = self.clone();
            if crew::start(move || own.read_all()).is_err() {
                if state.readers == 0 {
                    self.give_up(state);
                }
                return;
            }
            state.readers += 1;
        }
    }

    /// Goes one way after the other until nobody waits.
    fn read_all(self: Arc<Self>) {
        loop {
            let mut state = lock(&self.state);
            let walk = survive(|| self.next_walk(&mut state));
            if walk.is_none() {
                self.give_up(&mut state);
            }
            let Some(walk) = walk.flatten() else {
                state.readers -= 1;
                drop(state);
                return self.change.notify_all();
            };
            drop(state);
            let went = survive(|| {
                let home = lock(&self.homes).pop();
                let mut media = home.or_else(|| self.open(Rank::Pictures, None, 0).ok());
                // FFmpeg says only once that a part of an MP4 file is different: the next one who comes there has to hear it too.
                if walk.go(media.as_mut()) {
                    lock(&self.homes).extend(media);
                }
            });
            if went.is_none() {
                self.give_up(&mut lock(&self.state));
                self.change.notify_all();
            }
        }
    }

    /// The first errand, and all that lie on its way.
    fn next_walk(self: &Arc<Self>, state: &mut State) -> Option<Walk> {
        let mut walk = Walk::new(self.clone());
        while let Some(k) = state.waiting.iter().position(|e| walk.passes(e)) {
            let errand = state.waiting.remove(k)?;
            // Another reader can have been there in the meantime.
            if let What::Window(w) = errand.what
                && self.answer(state, w, errand.urgent)
            {
                self.change.notify_all();
                continue;
            }
            walk.add(errand);
        }
        (!walk.is_empty()).then_some(walk)
    }

    /// What is not there yet goes the long way.
    fn give_up(&self, state: &mut State) {
        state.given_up = true;
        state.waiting.clear();
        state.asks.values_mut().filter(|a| matches!(a, Ask::Waiting)).for_each(|a| *a = Ask::Unusual);
        state.pictures.values_mut().filter(|p| p.is_none()).for_each(|p| *p = Some(lost()));
    }

    /// This picture will not come.
    pub fn lose(&self, pts: i64, need: Need) {
        lock(&self.state).pictures.extend(need.each().map(|shape| ((pts, shape), Some(lost()))));
        self.change.notify_all();
    }

    /// The pictures of a window that are there already. next: the first one of them that was not given yet.
    fn collect(self: &Arc<Self>, state: &mut State, window: Window, next: &mut usize) -> (Pictures, Rest) {
        let shape = self.stored(window.shape);
        let mut ready = Vec::new();
        loop {
            match state.asks.get(&window) {
                Some(Ask::Slow(answer)) => {
                    let answer = answer.clone();
                    if std::mem::take(next) > 0 {
                        return (Vec::new(), Rest::Again);
                    }
                    return answer.map_or_else(|e| (Vec::new(), Rest::Trouble(e)), |all| (all, Rest::Nothing));
                }
                Some(Ask::Picked(list)) if *next == 0 && is_endless(shape, list.iter().map(|p| p.1 as usize).sum()) => {
                    state.asks.insert(window, Ask::Slow(Err(Trouble::LATE)));
                }
                Some(Ask::Picked(list)) => {
                    let list = list.clone();
                    let mut is_lost = false;
                    while let Some(&(pts, times)) = list.get(*next).filter(|_| !is_lost) {
                        match state.pictures.get(&(pts, shape)) {
                            Some(Some(p)) if matches!(**p, Picture::Lost) => is_lost = true,
                            Some(Some(p)) => {
                                ready.extend((0..times).map(|_| p.clone()));
                                *next += 1;
                            }
                            Some(None) => return (ready, Rest::Coming),
                            None => {
                                // It was given back, or there was no room for it.
                                self.order(state, shape, list[*next..].iter().map(|p| p.0), true);
                                self.start_reading(state);
                            }
                        }
                    }
                    if !is_lost {
                        QUICK.fetch_add(1, Ordering::Relaxed);
                        return (ready, Rest::Nothing);
                    }
                    ready.clear();
                    state.asks.insert(window, Ask::Unusual);
                    if std::mem::take(next) > 0 {
                        return (ready, Rest::Again);
                    }
                }
                Some(Ask::Unusual) => {
                    LONG.fetch_add(1, Ordering::Relaxed);
                    if shape == Shape::Jpeg {
                        return (Vec::new(), Rest::Here); // one after the other: together they take too much memory
                    }
                    state.asks.insert(window, Ask::Working);
                    let own = self.clone();
                    let order = Order { owner: self.id, urgent: true, picture: self.size(), length: None, fit: None };
                    pool::submit(order, move |_| own.long_way(window));
                }
                Some(Ask::Waiting | Ask::Working) => return (ready, Rest::Coming),
                None => {
                    self.ask(state, window, true);
                    self.start_reading(state);
                }
            }
        }
    }

    /// media: was sent somewhere already.
    pub fn cues(&self, media: &Media) -> Cues {
        let read = || if self.info.plain == 1 { media.cues().into() } else { Arc::default() };
        Cues::new(self.cues.get_or_init(read).clone())
    }

    /// Reads the first `seconds` and gives every key picture to a decoder. None when the file has to go the long way.
    fn read_keys(self: &Arc<Self>, seconds: i64) -> Option<Vec<(i64, f64)>> {
        const SHAPE: Shape = Shape::TinyBars;
        let home = lock(&self.homes).pop();
        let mut other = home.or_else(|| self.open(Rank::Pictures, None, 0).ok())?;
        other.seek(0).ok()?;
        let mut cues = self.cues(&other);
        lock(&self.homes).push(other);
        let mut media = self.open(Rank::Pictures, Some(seconds), 2).ok()?;
        media.only_video();
        let (tb, mut first, mut found) = (self.tb(), None, Vec::new());
        let shift = rescale(-media.info.zero(), MICRO, tb);
        let length = rescale(seconds, (1, 1), tb);
        // All times pass by here: whoever asks for a window of this part finds them.
        let (mut line, mut row, mut layered) = (Some(Line::new(&self.info)), Row::default(), false);
        while let Some((packet, facts)) = media.next_packet() {
            let clean = facts.flags & ffi::CLEAN != 0;
            let wrong = facts.flags & ffi::KEY != 0 && !clean && self.info.plain != 1;
            if facts.pts == NONE || facts.flags & (ffi::ODD | ffi::CHANGE) != 0 || wrong {
                return None;
            }
            if clean {
                lock(&self.state).times.note(&facts, facts.pts, self.info.plain == 2);
            }
            layered |= facts.layer > 0;
            line = line.and_then(|mut line| {
                line.add(&facts).ok()?;
                while let Some(time) = line.next(false).ok()? {
                    row.push(time);
                    cues.pass(&time).into_iter().for_each(|(entry, shown)| lock(&self.state).times.enter(entry, shown));
                }
                Some(line)
            });
            if !clean {
                continue;
            }
            // The numbers of the pictures in H.264 are short. A decoder that skips all between two key pictures takes a long step for one
            // back, and leaves the picture out. Which ones, only a decoder knows that gets them in one go.
            if self.info.codec == 1 && facts.flags & ffi::NEW == 0 {
                return None;
            }
            if facts.pts - *first.get_or_insert(facts.pts) >= length {
                break;
            }
            if found.last().is_some_and(|l: &(i64, f64)| l.0 >= facts.pts) {
                return None;
            }
            found.push((facts.pts, six_digits(tb.0 as f64 / tb.1 as f64 * (facts.pts + shift) as f64)));
            let mut state = lock(&self.state);
            if state.pictures.contains_key(&(facts.pts, SHAPE)) {
                continue;
            }
            state.pictures.insert((facts.pts, SHAPE), None);
            drop(state);
            let needs = HashMap::from([(facts.pts, Need { shapes: SHAPE.bit(), asked: SHAPE.bit() })]);
            self.submit(Job { pieces: vec![Arc::new(Piece { packet, facts })], needs });
        }
        let mut state = lock(&self.state);
        state.layered |= layered;
        state.times.learn(row.finished(line.is_some()));
        Some(found)
    }

    /// Bytes of one picture in full size.
    fn size(&self) -> usize {
        let points = self.info.width.max(16) as usize * self.info.height.max(16) as usize;
        points * 3 / 2 * if self.info.depth > 8 { 2 } else { 1 }
    }

    /// Gives work to the decoders, and waits when they have too much of it already.
    pub fn submit(self: &Arc<Self>, job: Job) {
        let weight = job.pieces.iter().map(|p| p.facts.size.max(0) as usize).sum();
        let mut state = lock(&self.state);
        while state.load > load() && !state.stop {
            state = self.wait(state);
        }
        state.load += weight;
        self.hand_over(&state, job, weight, self.fit.clone());
    }

    fn hand_over(self: &Arc<Self>, state: &State, job: Job, weight: usize, fit: Option<Arc<Fit>>) {
        let urgent = state.waits > 0 || job.needs.values().any(|n| n.asked != 0);
        let order = Order { owner: self.id, urgent, picture: self.size(), length: Some(job.pieces.len()), fit };
        let own = self.clone();
        pool::submit(order, move |hand| own.decode(job, weight, hand));
    }

    fn decode(self: Arc<Self>, mut job: Job, weight: usize, hand: Hand<'_>) {
        let stop = lock(&self.state).stop;
        let mut made = Vec::new();
        match hand {
            Hand::Card(seat) if stop => self.fit.iter().for_each(|fit| fit.given_back(seat.card)),
            _ if stop => {}
            Hand::Threads(threads, place) => {
                let mut tools = lock(&self.tools).pop().unwrap_or_default();
                if matches!(survive(|| self.decode_here(place, threads, &mut tools, &mut job, &mut made)), Some(Ok(()))) {
                    lock(&self.tools).push(tools);
                } else {
                    *place = None; // after an error nobody knows in which state it is
                }
            }
            Hand::Card(seat) => {
                let pieces = job.pieces.clone();
                let done = self.track.as_ref().zip(self.fit.as_ref()).is_some_and(|(track, fit)| {
                    seat.decode(self.id, track, fit, &pieces, |d, tools| self.decode_with(d, tools, &mut job, &mut made))
                });
                if done {
                    DECODED[1].fetch_add(pieces.len() as u64, Ordering::Relaxed);
                } else {
                    self.deliver(&mut made);
                    return self.hand_over(&lock(&self.state), job, weight, None);
                }
            }
        }
        self.deliver(&mut made);
        let mut state = lock(&self.state);
        // What did not come. Another task can have brought it.
        for (pts, need) in job.needs {
            need.each().for_each(|shape| _ = state.pictures.entry((pts, shape)).or_default().get_or_insert_with(lost));
        }
        state.load -= weight;
        drop(state);
        self.change.notify_all();
    }

    /// place: for the decoder, that may be there already.
    fn decode_here(&self, place: &mut Option<Decoder>, threads: usize, tools: &mut Tools, job: &mut Job, made: &mut Made) -> Result<(), Trouble> {
        if place.is_none() {
            *place = self.track.as_ref().and_then(|t| Decoder::new(t, threads as i32, None));
        }
        DECODED[0].fetch_add(job.pieces.len() as u64, Ordering::Relaxed);
        self.decode_with(place.as_mut().ok_or(Trouble(-12))?, tools, job, made)?;
        _ = place.take_if(|decoder| !decoder.is_like_new());
        Ok(())
    }

    /// made: pictures that are ready but nobody knows of yet.
    fn decode_with(&self, decoder: &mut Decoder, tools: &mut Tools, job: &mut Job, made: &mut Made) -> Result<(), Trouble> {
        let Tools { chains, greys } = tools;
        let mut asked = job.needs.values().filter(|n| n.asked != 0).count();
        if job.is_open() {
            decoder.forgive();
        }
        for piece in job.pieces.iter().map(Some).chain([None]) {
            decoder.send(piece.map(|p| &p.packet))?;
            self.take(decoder, chains, greys, &mut job.needs, &mut asked, made)?;
        }
        decoder.flush();
        Ok(())
    }

    /// Makes the small pictures of what the decoder has ready. asked: so many pictures are missing that somebody waits for.
    fn take(
        &self,
        decoder: &mut Decoder,
        chains: &mut [Option<Chain>; 5],
        greys: &mut Greys,
        needs: &mut HashMap<i64, Need>,
        asked: &mut usize,
        made: &mut Made,
    ) -> Result<(), Trouble> {
        const BATCH: usize = 48;
        let tb = (self.info.tb_num, self.info.tb_den);
        while let Some(pts) = decoder.receive()? {
            let Some(&need) = needs.get(&pts) else { continue };
            decoder.settle(need.shapes & !GREY == 0)?;
            // The two tiny shapes are taken for the same: not when the picture is of another size than the file says.
            let odd = self.info.wide != 0 && !decoder.wide();
            // VP9 and AV1 change their size without a word in the packets.
            let grown = self.info.codec == 3 && decoder.size() != (self.info.width, self.info.height);
            let mut small = decoder.plane().filter(|_| !grown).map(|plane| greys.make(&plane, need.shapes)).unwrap_or_default();
            for shape in need.each() {
                let mut own = small.get_mut(shape as usize).and_then(Option::take);
                let picture = if grown || (shape == Shape::TinyBars && odd) {
                    Picture::Lost
                } else if let Some(pixels) = own.take_if(|_| greys.is_proved(shape)) {
                    Picture::Grey(pixels)
                } else if shape == Shape::Color && need.asked & shape.bit() == 0 && waiting_colour() > colour() {
                    made.push(((pts, shape), None));
                    continue;
                } else {
                    let chain = &mut chains[shape as usize];
                    if chain.is_none() {
                        *chain = Chain::new(&shape.filters(), shape.formats());
                    }
                    let chain = chain.as_mut().ok_or(Trouble(-12))?;
                    if shape == Shape::Jpeg {
                        Picture::Frame(chain.frame(decoder, tb)?)
                    } else {
                        let mut pixels = vec![0u8; shape.size()].into_boxed_slice();
                        chain.pixels(decoder, tb, &mut pixels)?;
                        if let Some(own) = own {
                            greys.compare(shape, &own, &pixels);
                        }
                        shape.picture(pixels)
                    }
                };
                let picture = Arc::new(picture);
                if shape == Shape::Color {
                    (self.seen)(&picture);
                }
                made.push(((pts, shape), Some(picture)));
            }
            needs.remove(&pts);
            let waited = need.asked != 0;
            *asked -= usize::from(waited);
            if made.len() >= BATCH || (waited && *asked == 0) {
                self.deliver(made);
            }
        }
        Ok(())
    }

    fn deliver(&self, made: &mut Made) {
        if made.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        for (key, picture) in made.drain(..) {
            if picture.is_some() {
                state.pictures.insert(key, picture);
            } else {
                state.pictures.remove(&key);
            }
        }
        drop(state);
        self.change.notify_all();
    }

    fn long_way(&self, window: Window) {
        let collect = || {
            let mut all = Vec::new();
            self.long_way_of(window, &mut |picture, times| {
                if is_endless(window.shape, all.len() + times) {
                    return ControlFlow::Break(());
                }
                all.extend((0..times).map(|_| picture.clone()));
                ControlFlow::Continue(())
            })?;
            Ok(all)
        };
        let result = survive(collect).unwrap_or(Err(Trouble(-1)));
        lock(&self.state).asks.insert(window, Ask::Slow(result));
        self.change.notify_all();
    }

    /// One window as ffmpeg.exe would do it. show: gets every picture, and how often it is put out.
    fn long_way_of(&self, window: Window, show: &mut dyn FnMut(Arc<Picture>, usize) -> ControlFlow<()>) -> Result<(), Trouble> {
        let jpeg = window.shape == Shape::Jpeg;
        let mut media = self.open(Rank::Pictures, None, i32::from(jpeg))?;
        let filters = format!("fps={}/{},{}", window.fps.0, window.fps.1, window.shape.filters());
        let ask = Slow {
            start: Some(window.start),
            length: window.length,
            patience: patience(window),
            filters: &filters,
            formats: window.shape.formats(),
            every: false,
            threads: power::own_threads(),
            whole: jpeg,
        };
        let mut late = false;
        media.window(&ask, &mut |shot: Shot<'_>| {
            let picture = Arc::new(shot.frame.map_or_else(|| window.shape.picture(shot.data.into()), Picture::Frame));
            if window.shape == Shape::Color {
                (self.seen)(&picture);
            }
            let next = show(picture, shot.times);
            late = next.is_break();
            next
        })?;
        if late { Err(Trouble::LATE) } else { Ok(()) }
    }
}

/// Makes a JPEG of every picture of a window and unpacks it again. The order counts: how much a picture loses depends on those before it.
pub struct Press {
    jpeg: Jpeg,
    rate: (i32, i32),
}

impl Press {
    pub fn new(rate: Ratio) -> Result<Press, Trouble> {
        Ok(Press { jpeg: Jpeg::new().ok_or(Trouble(-12))?, rate: (rate.0 as i32, rate.1 as i32) })
    }

    /// Blue, green, red; width; height. file: also gives back the JPEG itself, for comparisons.
    pub fn take<'a>(&'a mut self, picture: &'a Picture, file: Option<&mut Vec<u8>>) -> Result<(&'a [u8], usize, usize), Trouble> {
        match picture {
            Picture::Frame(frame) => {
                self.jpeg.add(frame, self.rate, file)?;
                Ok(self.jpeg.pixels())
            }
            _ => Err(Trouble(-22)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sha1::Sha1;
    use std::path::PathBuf;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::Duration;

    /// Twelve seconds of H.264, 320 x 136, 24 pictures a second, a key picture every two seconds, with sound.
    const CLIP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip.mkv");
    /// Eight seconds of HEVC with 10 bits, 960 x 540, 24 pictures a second, a key picture every two seconds with pictures after it that
    /// need the ones before it, without sound.
    const CLIP_HEVC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip-hevc.mkv");
    /// The same as an MP4.
    const CLIP_MP4: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip-hevc.mp4");
    /// Four seconds of H.264, 320 x 136, 24 pictures a second, a key picture every second, and four more seconds from another encoder. The
    /// header knows only the first one.
    const CLIP_GLUED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip-glued.mkv");
    /// The same, but the second half says what its colours mean.
    const CLIP_COLOURS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip-colours.mkv");
    /// Seven seconds of H.264, 160 x 90, 25 pictures a second, a key picture every two seconds. The sound begins after 1.3 seconds.
    const CLIP_LATE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip-late.mkv");
    /// Twelve seconds of H.264, 320 x 136, 24 pictures a second, a key picture every two seconds with pictures after it that need the ones
    /// before it, without sound. A decoder that begins at one of them misses some that it should forget.
    const CLIP_OPEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip-open.mkv");
    /// The same with a key picture every second, and no picture needs one that is shown between two others.
    const CLIP_FLAT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip-flat.mkv");
    /// Milliseconds, pictures a second, shape.
    const WINDOWS: [(i64, i64, Ratio, Shape); 8] = [
        (0, 3000, (12, 1), Shape::Tiny),
        (2500, 4000, (5, 1), Shape::TinyBars),
        (1000, 9000, (4, 1), Shape::SmallBars),
        (0, 11_000, (1, 1), Shape::Color),
        (3000, 0, (1, 2), Shape::Jpeg),
        (5300, 2000, (12, 1), Shape::Tiny),
        (5300, 2000, (24, 1), Shape::SmallBars),
        (9000, 8000, (10, 1), Shape::TinyBars),
    ];

    fn window((start, length, fps, shape): (i64, i64, Ratio, Shape)) -> Window {
        Window { start: start * 1000, length: (length > 0).then_some(length * 1000), fps, shape }
    }

    fn compare(path: PathBuf) -> (usize, usize) {
        compare_at(path, WINDOWS.map(window).to_vec())
    }

    /// A copy of a clip with something done to its bytes.
    fn changed(clip: &str, name: &str, change: impl FnOnce(&mut Vec<u8>)) -> PathBuf {
        let path = std::env::temp_dir().join(format!("skipmark-{}-{name}.mkv", std::process::id()));
        let mut bytes = std::fs::read(clip).unwrap();
        change(&mut bytes);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn open(path: &Path, quick: bool) -> Film {
        let mut film = Film::open(path, |_| ()).unwrap();
        let inner = Arc::get_mut(&mut film.inner).unwrap();
        inner.quick &= quick;
        // A card makes something else of damaged pictures than the processor, and neither says a word.
        if !path.starts_with(env!("CARGO_MANIFEST_DIR")) {
            inner.fit = None;
        }
        film
    }

    fn points(film: &Film, window: Window) -> Vec<Vec<u8>> {
        let mut press = Press::new(window.fps).unwrap();
        let mut one = |p: &Picture| match p {
            Picture::Grey(points) => points.to_vec(),
            Picture::Sight(sight) => sight.pixels().unwrap().to_vec(),
            other => press.take(other, None).unwrap().0.to_vec(),
        };
        film.frames(window).unwrap().iter().map(|p| one(p)).collect()
    }

    /// Looks at all windows the quick way and the long one, which has to come to the same. Damaged pictures are the exception, those come
    /// out of FFmpeg a little different each time: they must not go the quick way at all. Returns how many windows went the quick way,
    /// and how many had no pictures.
    fn compare_at(path: PathBuf, windows: Vec<Window>) -> (usize, usize) {
        let work = move || {
            let (quick, long) = (open(&path, true), open(&path, false));
            quick.expect(&windows);
            // Nobody tells this one what comes next.
            let alone = open(&path, true);
            let (mut went, mut empty) = (0, 0);
            for window in windows {
                let b = points(&long, window);
                empty += usize::from(b.is_empty());
                for (film, one) in [(&quick, 1), (&alone, 0)] {
                    let a = points(film, window);
                    assert_eq!(a.len(), b.len(), "{window:?}");
                    if matches!(lock(&film.inner.state).asks[&window], Ask::Picked(_)) {
                        let other = (0..a.len()).filter(|&k| a[k] != b[k]).collect::<Vec<_>>();
                        assert!(other.is_empty(), "{window:?}: {other:?}");
                        went += one;
                    }
                }
            }
            let keys = |film: &Film| film.key_pictures(9).unwrap().iter().map(|(t, p)| (t.to_bits(), p.grey().to_vec())).unzip();
            let [a, b]: [(Vec<_>, Vec<_>); 2] = [&quick, &long].map(keys);
            // The quick way leaves them all to the long one when something is wrong with one, and then it is FFmpeg twice.
            let found = quick.inner.read_keys(9);
            let state = lock(&quick.inner.state);
            let is_lost = |k: &(i64, f64)| matches!(&state.pictures[&(k.0, Shape::TinyBars)], Some(p) if matches!(**p, Picture::Lost));
            assert!(a.0 == b.0 && (a.1 == b.1 || found.is_none_or(|all| all.iter().any(is_lost))));
            (went, empty)
        };
        // Somebody who waits for a picture that never comes would wait forever.
        let (tell, hear) = channel();
        let thread = std::thread::spawn(move || tell.send(work()));
        match hear.recv_timeout(Duration::from_secs(900)) {
            Ok(quick) => quick,
            Err(RecvTimeoutError::Timeout) => panic!("nobody answers"),
            Err(RecvTimeoutError::Disconnected) => std::panic::resume_unwind(thread.join().unwrap_err()),
        }
    }

    #[test]
    fn the_quick_way_comes_to_the_same() {
        assert_eq!(compare(CLIP.into()), (WINDOWS.len(), 0));
        // The last window begins after its end.
        assert_eq!(compare(CLIP_HEVC.into()), (WINDOWS.len(), 1));
        assert_eq!(compare(CLIP_MP4.into()), (WINDOWS.len(), 1));
    }

    #[test]
    fn key_pictures_are_found_without_the_others() {
        for (path, count) in [(CLIP, 5), (CLIP_HEVC, 4), (CLIP_MP4, 4)] {
            let film = open(path.as_ref(), true);
            assert_eq!(film.inner.read_keys(9).map(|all| all.len()), Some(count), "{path}");
        }
    }

    /// ffmpeg jumps to the last key picture that is decoded before a window begins, and in an MP4 one can be decoded before that moment
    /// but shown after it. What it makes of such a window only the long way knows.
    #[test]
    fn a_window_just_before_a_key_picture() {
        let at = |start| window((start, 1000, (12, 1), Shape::SmallBars));
        assert_eq!(compare_at(CLIP_MP4.into(), [1800, 2000, 3750, 4010].map(at).to_vec()), (4, 0));
        assert_eq!(compare_at(CLIP_MP4.into(), [1850, 1990, 3900, 5999].map(at).to_vec()), (0, 0));
    }

    /// ffmpeg leaves the other pictures out already while it looks for the beginning of a film, and does not find that of its pictures. Then
    /// the first packet of the sound is where the film begins. The times are those of ffmpeg 5.1.
    #[test]
    fn a_film_whose_sound_begins_later() {
        for quick in [true, false] {
            let all = open(CLIP_LATE.as_ref(), quick).key_pictures(9).unwrap();
            assert_eq!(all.iter().map(|k| k.0).collect::<Vec<_>>(), [-1.279, 0.721, 2.721, 4.721], "{quick}");
        }
        assert_eq!(compare(CLIP_LATE.into()), (WINDOWS.len(), 1));
    }

    /// Some files call pictures key pictures at which no decoder can begin. ffmpeg begins there all the same, and has nothing to show up to
    /// the next real one.
    #[test]
    fn a_key_picture_that_is_none() {
        let path = changed(CLIP, "fake", |bytes| {
            // Without an index ffmpeg goes by the key pictures.
            assert_eq!(bytes.split_off(185_228)[..4], [0x1c, 0x53, 0xbb, 0x6b]);
            // The block of the picture 5.088 seconds after the beginning: track, time, flags.
            assert_eq!(bytes[79_859..79_863], [0x81, 4, 0x75, 0]);
            bytes[79_862] = 0x80;
        });
        let at = |start| window((start, 1000, (12, 1), Shape::SmallBars));
        assert_eq!(compare_at(path.clone(), [5200, 5900].map(at).to_vec()), (0, 0));
        // The next one comes after 6.046 seconds, and ffmpeg begins at the wrong one a little longer.
        assert_eq!(compare_at(path.clone(), [6050, 6100, 2500, 4900, 7000].map(at).to_vec()), (5, 0));
        _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_decoder_that_begins_in_the_middle_of_a_film() {
        assert_eq!(compare(CLIP_OPEN.into()), (WINDOWS.len(), 0));
        assert_eq!(compare(CLIP_FLAT.into()), (WINDOWS.len(), 0));
    }

    /// The decoder forgives that pictures from before the first one are missing, but not that one is gone after it.
    #[test]
    fn a_picture_that_was_never_there() {
        for at in [13_370, 16_477, 36_381] {
            let path = changed(CLIP_FLAT, &format!("never-{at}"), |bytes| {
                assert_eq!(bytes[at], 0xa3, "a block");
                bytes[at] = 0xec; // one that is skipped
            });
            let (quick, empty) = compare(path.clone());
            assert!((1..WINDOWS.len()).contains(&quick) && empty == 0, "{at}: {quick} {empty}");
            _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_film_from_two_encoders() {
        // The key pictures of the second one say themselves how to decode them.
        assert_eq!(compare(CLIP_GLUED.into()), (WINDOWS.len(), 1));
    }

    /// What the second half of a film says about its colours must not count for the first one, which says nothing.
    #[test]
    fn colours_do_not_run_over() {
        let (film, long) = (open(CLIP_COLOURS.as_ref(), true), open(CLIP_COLOURS.as_ref(), false));
        for window in [5000, 0].map(|start| window((start, 1500, (4, 1), Shape::Color))) {
            assert!(points(&film, window) == points(&long, window), "{window:?}");
            assert!(matches!(lock(&film.inner.state).asks[&window], Ask::Picked(_)), "{window:?}: the long way");
        }
    }

    /// Somebody has taken a part of a window already when one of its pictures gets lost, and the others are gone too in the meantime.
    #[test]
    fn a_picture_gets_lost_halfway() {
        let (film, window) = (open(CLIP.as_ref(), true), window(WINDOWS[2]));
        let all = points(&film, window);
        let inner = &film.inner;
        let mut state = lock(&inner.state);
        let Ask::Picked(list) = &state.asks[&window] else { panic!("the long way") };
        let place = (list[9].0, window.shape);
        state.pictures.insert(place, Some(Arc::new(Picture::Lost)));
        let mut next = 5;
        let (ready, rest) = inner.collect(&mut state, window, &mut next);
        assert!(ready.is_empty() && rest == Rest::Again && next == 0);
        drop(state);
        assert!(points(&film, window) == all);
    }

    #[test]
    fn damaged_pictures_go_the_long_way() {
        let mut some = 0;
        for step in [25_013, 15_013, 9973, 4001, 997] {
            let path = changed(CLIP, &step.to_string(), |bytes| (70_000..bytes.len() - 60_000).step_by(step).for_each(|k| bytes[k] ^= 0x5a));
            let (quick, empty) = compare(path.clone());
            assert!(quick < WINDOWS.len() && empty == 0, "{step}: {quick} {empty}");
            some += quick;
            _ = std::fs::remove_file(path);
        }
        // Only those that hold damaged pictures.
        assert!(some > 0);
    }

    /// As a download leaves it that lost something. The last picture before the hole is cut off, and HEVC does not mark such pictures.
    /// The holes are where wrong pictures come out of the quick way when nobody listens to what the reader and the decoder complain about.
    #[test]
    fn a_hole_in_the_file() {
        for (clip, name, holes) in [(CLIP, "h264", [15_000, 27_014, 63_056, 111_112]), (CLIP_HEVC, "hevc", [27_014, 75_070, 93_091, 99_098])] {
            let mut quick = 0;
            for (at, size) in holes.into_iter().zip([700, 3000].into_iter().cycle()) {
                let zeros = changed(clip, &format!("{name}-zeros-{at}"), |bytes| bytes[at..at + size].fill(0));
                let gone = changed(clip, &format!("{name}-gone-{at}"), |bytes| _ = bytes.drain(at..at + size));
                for path in [zeros, gone] {
                    quick += compare(path.clone()).0;
                    _ = std::fs::remove_file(path);
                }
            }
            // Those that do not reach the hole.
            assert!(quick > 0, "{name}");
        }
    }

    #[test]
    fn a_file_that_ends_too_early() {
        let path = changed(CLIP, "short", |bytes| bytes.truncate(110_000));
        assert_eq!(compare(path.clone()).1, 1);
        _ = std::fs::remove_file(path);
    }

    #[test]
    fn sound_prints_are_those_of_ffmpeg() {
        let film = open(Path::new(CLIP), true);
        for (start, seconds, count, print) in PRINTS {
            let (sound, said) = film.sound(start, seconds, Rank::Beginning);
            let mut sum = Sha1::default();
            let sound = sound.unwrap();
            sound.iter().for_each(|n| sum.update(&n.to_le_bytes()));
            assert_eq!((sound.len(), sum.hex().as_str(), said.as_str()), (count, print, ""));
        }
    }

    /// Start and length in seconds, how many numbers ffmpeg 5.1 gives, and the SHA-1 of them. (7.1 cuts six samples elsewhere after a
    /// jump, which changes a single bit now and then.)
    const PRINTS: [(i64, i64, usize, &str); 2] =
        [(0, 12, 75, "e937f8a8e97a07279754d18a5d7d9b7858267881"), (3, 8, 43, "542083c660915d09469dca9d4ce66b338d70b09e")];
}
