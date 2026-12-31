//! The way of a reader through a part of a film: it finds out which pictures the windows are made of, and hands the packets of every
//! stretch between two clean key pictures to the decoders.
use crate::ffi::{self, Facts, Info, Media, NONE, Packet};
use crate::film::{Ask, Errand, GREY, Inner, Job, Need, Piece, What, lost};
use crate::io::lock;
use crate::pick::Picker;
use crate::picture::{Shape, Window};
use crate::times::{Cues, Row, Time};
use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BinaryHeap, HashMap, VecDeque};
use std::sync::Arc;

/// So many packets with a later time prove that no earlier one is still to come: H.264 and HEVC hold back 16 pictures at most.
const DEPTH: usize = 17;
/// Shorter stretches than this are decoded together.
const STRETCH: usize = 12;

/// The quick way does not know how to go on: the long way does.
#[derive(Debug)]
pub struct Strange;

/// Looks whether the decoder holds back enough pictures to bring them into order. FFmpeg finds out how many that are while it decodes
/// when the file does not say it, and drops pictures at such a place: then only the long way gives the same.
struct Order {
    depth: usize,
    recent: VecDeque<i64>,
}

impl Order {
    /// pts: the time of the next picture as they are stored.
    fn fits(&mut self, pts: i64) -> bool {
        let later = self.recent.iter().filter(|&&p| p > pts).count();
        if self.recent.len() >= DEPTH {
            self.recent.pop_front();
        }
        self.recent.push_back(pts);
        later <= self.depth
    }
}

/// Brings the pictures into the order they are shown.
pub struct Line {
    codec: i32,
    /// Matroska: `Cues` knows what to do with a wrong key picture.
    cues: bool,
    order: Order,
    coming: BinaryHeap<Reverse<Time>>,
    last: Option<i64>,
}

impl Line {
    pub fn new(info: &Info) -> Line {
        let order = Order { depth: info.delay.max(0) as usize, recent: VecDeque::new() };
        Line { codec: info.codec, cues: info.plain == 1, order, coming: BinaryHeap::new(), last: None }
    }

    pub fn add(&mut self, facts: &Facts) -> Result<(), Strange> {
        let is = |flag: i32| facts.flags & flag != 0;
        let wrong = is(ffi::KEY) && !is(ffi::CLEAN) && !self.cues;
        if facts.pts == NONE || is(ffi::ODD) || wrong || (self.codec == 1 && !self.order.fits(facts.pts)) {
            return Err(Strange);
        }
        let (clean, key, lonely) = (is(ffi::CLEAN), is(ffi::KEY), is(ffi::LONELY));
        self.coming.push(Reverse(Time { pts: facts.pts, duration: facts.duration, clean, key, lonely }));
        Ok(())
    }

    /// The next picture, as soon as no earlier one can come. over: nothing comes any more.
    pub fn next(&mut self, over: bool) -> Result<Option<Time>, Strange> {
        let depth = if self.codec == 3 { 1 } else { DEPTH };
        if !over && self.coming.len() <= depth {
            return Ok(None);
        }
        let Some(Reverse(time)) = self.coming.pop() else { return Ok(None) };
        if self.last.is_some_and(|l| l >= time.pts) {
            return Err(Strange);
        }
        self.last = Some(time.pts);
        Ok(Some(time))
    }
}

/// Packets from one clean key picture to the next.
struct Stretch {
    from: i64,
    top: i64,
    pieces: Vec<Arc<Piece>>,
    needs: HashMap<i64, Need>,
}

impl Stretch {
    fn is_grey(&self) -> bool {
        self.needs.values().any(|n| n.shapes & GREY != 0)
    }

    /// So many packets have to be decoded for what is needed.
    fn last_need(&self) -> usize {
        self.pieces.iter().rposition(|p| self.needs.contains_key(&p.facts.pts)).map_or(0, |k| k + 1)
    }
}

/// A window with the pictures it is made of, as far as they are known.
struct Search {
    window: Window,
    picker: Picker,
    urgent: bool,
}

/// Errands that lie together.
pub struct Walk {
    film: Arc<Inner>,
    /// Microseconds after the beginning.
    low: i64,
    high: i64,
    asks: Vec<Search>,
    /// Pictures whose times were known before.
    orders: BTreeMap<i64, Need>,
    stretches: VecDeque<Stretch>,
    row: Row,
    cues: Cues,
    /// The film has pictures in layers.
    layered: bool,
}

impl Walk {
    pub fn new(film: Arc<Inner>) -> Walk {
        let (asks, orders, stretches, row, cues) = Default::default();
        Walk { film, low: i64::MAX, high: i64::MIN, asks, orders, stretches, row, cues, layered: false }
    }

    pub fn is_empty(&self) -> bool {
        self.asks.is_empty() && self.orders.is_empty()
    }

    /// Is it on the way?
    pub fn passes(&self, errand: &Errand) -> bool {
        const NEAR: i64 = 6_000_000;
        self.is_empty() || (errand.low <= self.high.saturating_add(NEAR) && errand.high >= self.low - NEAR)
    }

    pub fn add(&mut self, errand: Errand) {
        self.low = self.low.min(errand.low);
        self.high = self.high.max(errand.high);
        match errand.what {
            What::Window(window) => self.asks.push(Search { window, picker: self.film.picker(&window), urgent: errand.urgent }),
            What::Pictures(shape, times) => {
                times.into_iter().for_each(|t| self.orders.entry(t).or_default().add(shape, errand.urgent));
            }
        }
    }

    /// Reads until everything was found, and gives it to the decoders. What cannot be had this way goes the long one. False: something
    /// strange was in the way.
    pub fn go(mut self, media: Option<&mut Media>) -> bool {
        let done = media.ok_or(Strange).and_then(|m| self.read(m));
        let film = self.film.clone();
        let mut state = lock(&film.state);
        // Nobody may trust the times around something strange.
        state.times.learn(self.row.finished(done.is_ok()));
        state.layered |= self.layered;
        for ask in self.asks {
            state.asks.insert(ask.window, Ask::Unusual);
        }
        // Nobody else will bring these.
        let left = self.stretches.into_iter().flat_map(|s| s.needs).chain(self.orders);
        for (pts, need) in left {
            for shape in need.each() {
                state.pictures.insert((pts, shape), Some(lost()));
            }
        }
        drop(state);
        film.change.notify_all();
        done.is_ok()
    }

    /// Goes to the first packet of the way.
    fn begin(&mut self, media: &mut Media) -> Result<Option<(Packet, Facts)>, Strange> {
        let plain = self.film.info.plain;
        // In an MP4 file the way would begin at a key picture that is only shown later, and miss those before it.
        let mut start = (self.low - if plain == 2 { 1_000_000 } else { 0 }).max(0);
        // The index of some Matroska files leads to pictures at which no decoder can begin: then it is the place before that one, or one
        // still further back. Microseconds.
        for back in [1, 1_000_000, 4_000_000, 16_000_000, 0] {
            media.seek(start).map_err(|_| Strange)?;
            self.cues = self.film.cues(media);
            media.only_video();
            let first = media.next_packet();
            match &first {
                Some((_, facts)) if back > 0 && start > 0 && plain == 1 && facts.flags & ffi::CLEAN == 0 && facts.pts != NONE => {
                    start = (self.film.after(facts.pts).min(start) - back).max(0);
                }
                _ => return Ok(first),
            }
        }
        Err(Strange)
    }

    fn read(&mut self, media: &mut Media) -> Result<(), Strange> {
        let mut first = self.begin(media)?;
        let mut line = Line::new(&self.film.info);
        let (mut spare, mut over) = (None, false);
        // The last picture: of all, and of those that others need.
        let mut last = [None; 2];
        while !over && self.wants_more(&mut spare) {
            match first.take().or_else(|| media.next_packet()) {
                Some((packet, facts)) => {
                    line.add(&facts)?;
                    self.keep(packet, facts)?;
                }
                // Not the end of the film: behind a bad place of the disk it goes on, for whoever begins there.
                None if self.film.source.is_faulty() => return Err(Strange),
                None => over = true,
            }
            while let Some(time) = line.next(over)? {
                last = [Some(time), if time.lonely { last[1] } else { Some(time) }];
                self.show(time)?;
            }
        }
        if over {
            self.row.over();
            self.end(last)?;
        }
        while !self.stretches.is_empty() {
            self.dispatch(over);
        }
        Ok(())
    }

    fn wants_more(&self, spare: &mut Option<usize>) -> bool {
        if !self.is_empty() {
            return true;
        }
        // The rest of the last stretch when it is not long: somebody will ask for it too, and then all of it had to be decoded again.
        let Some(open) = self.stretches.iter().rfind(|s| s.is_grey()) else { return false };
        let left = spare.get_or_insert(DEPTH + STRETCH.max(open.pieces.len() / 3));
        *left = left.saturating_sub(1);
        *left > 0
    }

    /// The next packet belongs to the last stretch, or begins a new one.
    fn keep(&mut self, packet: Packet, facts: Facts) -> Result<(), Strange> {
        self.layered |= facts.layer > 0;
        if self.layered && self.asks.iter().any(|a| a.window.shape == Shape::Jpeg) {
            return Err(Strange);
        }
        let clean = facts.flags & ffi::CLEAN != 0;
        if clean || facts.flags & ffi::CHANGE != 0 {
            let before = self.stretches.back().map_or(facts.pts, |s| s.top.min(facts.pts));
            lock(&self.film.state).times.note(&facts, before, self.film.info.plain == 2);
        }
        if clean && self.stretches.back().is_some_and(|s| s.top >= facts.pts) {
            return Err(Strange); // two recordings one after the other
        }
        if clean && self.stretches.back().is_none_or(|s| s.pieces.len() >= STRETCH) {
            self.stretches.push_back(Stretch { from: facts.pts, top: facts.pts, pieces: Vec::new(), needs: HashMap::new() });
        }
        let now = self.stretches.back_mut().ok_or(Strange)?;
        now.top = now.top.max(facts.pts);
        now.pieces.push(Arc::new(Piece { packet, facts }));
        Ok(())
    }

    /// The next picture in the order they are shown.
    fn show(&mut self, time: Time) -> Result<(), Strange> {
        self.row.push(time);
        for (entry, shown) in self.cues.pass(&time) {
            lock(&self.film.state).times.enter(entry, shown);
        }
        if self.cues.is_hopeless() {
            return Err(Strange);
        }
        for k in 0..self.asks.len() {
            if !(time.lonely && self.asks[k].window.shape == Shape::Jpeg) {
                self.advance(k, |picker| picker.push(time.pts))?;
            }
        }
        while let Some(order) = self.orders.first_entry().filter(|o| *o.key() <= time.pts) {
            let (pts, need) = order.remove_entry();
            // One that did not come at its time will not come at all.
            let place = self.stretches.iter_mut().rev().find(|s| s.from <= pts).filter(|_| pts == time.pts);
            match place {
                Some(s) => s.needs.entry(pts).or_default().join(need),
                None => self.film.lose(pts, need),
            }
        }
        self.finish();
        while self.stretches.get(1).is_some_and(|next| time.pts >= next.from) {
            self.dispatch(true);
        }
        Ok(())
    }

    /// Lets the picker of a window go on, and marks the new pictures as needed unless they are there already or on their way.
    fn advance(&mut self, k: usize, step: impl FnOnce(&mut Picker)) -> Result<(), Strange> {
        let ask = &mut self.asks[k];
        let before = ask.picker.picked.len();
        step(&mut ask.picker);
        if ask.picker.picked.len() == before {
            return Ok(());
        }
        let shape = self.film.stored(ask.window.shape);
        let mut state = lock(&self.film.state);
        for &(pts, _) in &ask.picker.picked[before..] {
            if let Entry::Vacant(place) = state.pictures.entry((pts, shape)) {
                // None: a picture before the first one at which decoding can begin.
                let stretch = self.stretches.iter_mut().rev().find(|s| s.from <= pts).ok_or(Strange)?;
                place.insert(None);
                stretch.needs.entry(pts).or_default().add(shape, ask.urgent);
            }
        }
        Ok(())
    }

    /// The file is over: some windows reach further.
    fn end(&mut self, last: [Option<Time>; 2]) -> Result<(), Strange> {
        for k in 0..self.asks.len() {
            if let Some(last) = last[usize::from(self.asks[k].window.shape == Shape::Jpeg)] {
                if last.duration < 2 {
                    return Err(Strange); // how long the last picture stays has to be guessed
                }
                self.advance(k, |picker| picker.over(last.pts + last.duration))?;
            }
        }
        self.asks.iter_mut().for_each(|a| a.picker.done = true);
        self.finish();
        Ok(())
    }

    /// Hands over the windows that are complete.
    fn finish(&mut self) {
        if self.asks.iter().all(|a| !a.picker.done) {
            return;
        }
        let mut state = lock(&self.film.state);
        self.asks.retain_mut(|ask| {
            if ask.picker.done {
                let picked = std::mem::take(&mut ask.picker.picked).into();
                let answer = if state.times.is_unusual(&ask.picker) { Ask::Unusual } else { Ask::Picked(picked) };
                state.asks.insert(ask.window, answer);
            }
            !ask.picker.done
        });
        drop(state);
        self.film.change.notify_all();
    }

    /// The first stretch goes to the decoders, if anybody needs one of its pictures. whole: nothing of it is still to come.
    fn dispatch(&mut self, whole: bool) {
        let Some(mut first) = self.stretches.pop_front() else { return };
        let known = self.row.finished(false);
        if first.needs.is_empty() {
            return lock(&self.film.state).times.learn(known);
        }
        let grey = first.is_grey();
        let mut until = i64::MAX;
        if let Some(next) = self.stretches.front() {
            until = next.from;
            // Pictures shown before the next key picture but stored after it belong to this stretch: they need both sides.
            let early = |p: &Arc<Piece>| p.facts.pts < until && (grey || first.needs.contains_key(&p.facts.pts));
            if let Some(k) = next.pieces.iter().rposition(early) {
                first.pieces.extend(next.pieces[..=k].iter().cloned());
            }
        }
        let end = first.last_need();
        let rest = first.pieces.len() - end;
        if !(grey && whole && (rest <= STRETCH || rest * 4 <= first.pieces.len())) {
            first.pieces.truncate(end);
        }
        let along = if grey { self.film.along(first.from) } else { 0 };
        let mut state = lock(&self.film.state);
        state.times.learn(known);
        state.layered |= self.layered;
        for piece in first.pieces.iter().filter(|p| along != 0 && (first.from..until).contains(&p.facts.pts)) {
            for shape in (Need { shapes: along, asked: 0 }).each() {
                if let Entry::Vacant(place) = state.pictures.entry((piece.facts.pts, shape)) {
                    place.insert(None);
                    first.needs.entry(piece.facts.pts).or_default().add(shape, false);
                }
            }
        }
        drop(state);
        first.pieces.truncate(first.last_need());
        if !self.layered {
            let is_spare = |p: &Piece| p.facts.flags & (ffi::LONELY | ffi::HEAD) == ffi::LONELY && !first.needs.contains_key(&p.facts.pts);
            first.pieces.retain(|p| !is_spare(p));
        }
        self.film.submit(Job { pieces: first.pieces, needs: first.needs });
    }
}
