//! End credits.
//!
//! find_credits() returns what plex::detect() finds, unchanged: the same method Plex uses, and no marker when it finds none.
//!
//! refined_credits() is optional (--refine) and goes further than Plex:
//! 1. it starts from the same answer, or from the closing music when there is none;
//! 2. around that point the picture is read again once per second and the start is moved to the first real credit card:
//!    - text that also sits in the same place in the middle of the episode is a channel logo and is ignored;
//!    - a small, weak patch of "text" is ignored (clothes, walls, props);
//!    - the walk goes over short gaps between cards, and stops at story.
//! 3. shared::shared_start() checks that against the neighbours: the closing sequence shows the same picture in every episode;
//! 4. refine::snap() puts the result on the cut or on the black gap;
//! 5. slides::montage() looks for a row of still pictures between the story and that place (Korean series).
use crate::crew;
use crate::films::{Answer, Fault, Films, Found, More, Pair, TextMap, window};
use crate::num::{argmax, median, percentile, round3};
use crate::picture::{Picture, Shape, Window};
use crate::pixels::grow;
use crate::plex::{detect, glance, windows};
use crate::refine::{Side, snap};
use crate::shared::{Heard, expect_start, shared_start};
use crate::slides::{behind_the_scenes, late_rows, late_window, montage, scene_between};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Size of the text map.
pub const MAP: (usize, usize) = (160, 88);
/// Rows of it from here on belong to subtitles.
pub const PICTURE: usize = 66;
/// Text cells that make a frame a credit card.
pub const CARD: usize = 24;
/// Fewer cells still count next to a card (first name scrolling in).
const FAINT: usize = 6;
/// Below this the frame is a plain card or black.
const CARD_ENT: f64 = 0.45;
/// Below this the frame is black.
const BLACK_ENT: f64 = 0.1;
/// Seconds allowed between two cards.
const BRIDGE: i64 = 12;
/// Picture change (0-255) that counts as a hard cut.
const CUT: f64 = 20.0;
/// More cuts than this between two texts: the earlier one is a sign in the story.
const MAX_CUTS: usize = 2;
const MAX_BACK: f64 = 600.0;
/// Seconds: shorter text with a scene after it may be a sign in the story.
const ROLL: i64 = 8;
const ROLL_: f64 = ROLL as f64;
/// Seconds read at a time.
const CHUNK: i64 = 20;
/// So many of these chunks are in memory together.
const CHUNKS: usize = 10;
/// So many are foreseen: the end of a film of four hours. A damaged file may say that it goes on for years.
const FORESEEN: usize = 90;

fn count(on: impl IntoIterator<Item = bool>) -> usize {
    on.into_iter().filter(|&v| v).count()
}

/// How many cells hold text that is no channel logo.
fn cells(map: &TextMap, logo: &[bool]) -> usize {
    count(map.iter().zip(logo).map(|(&m, &l)| m && !l))
}

/// The map without the channel logo.
fn without(map: &TextMap, logo: &[bool]) -> Vec<bool> {
    map.iter().zip(logo).map(|(&m, &l)| m && !l).collect()
}

fn both(a: &[bool], b: &[bool]) -> usize {
    count(a.iter().zip(b).map(|(&a, &b)| a && b))
}

/// So many looks are taken at the body of the episode.
const SAMPLES: usize = 16;

fn body(duration: f64) -> Vec<Window> {
    const FROM: f64 = 0.15;
    const TO: f64 = 0.75;
    let place = |k: usize| if k + 1 == SAMPLES { TO } else { k as f64 * ((TO - FROM) / (SAMPLES - 1) as f64) + FROM };
    (0..SAMPLES).map(|k| window(duration * place(k), 1.0, (1, 1), Shape::Color)).collect()
}

/// Places that hold text again and again through the body of the episode: channel logos and watermarks.
pub fn logo_mask(films: &dyn Films, file: usize, duration: f64) -> Answer<Vec<bool>> {
    let windows = body(duration);
    films.expect(file, &windows);
    let mut pictures = Vec::new();
    for w in windows {
        pictures.extend(films.pictures(file, w)?.first().cloned());
    }
    let mut seen = vec![0; MAP.0 * MAP.1];
    for map in films.text_maps(&pictures)? {
        seen.iter_mut().zip(map.iter()).for_each(|(s, &m)| *s += usize::from(m));
    }
    let often: Vec<bool> = seen.into_iter().map(|s| s >= (SAMPLES / 5).max(3)).collect();
    Ok(grow(&often, MAP.0, MAP.1, 3))
}

/// One reading of the picture.
#[derive(Clone, Copy, Debug)]
struct Second {
    /// Text cells.
    cells: usize,
    ent: f64,
    /// Change since the previous second.
    jump: f64,
}

/// What a second counts as that cannot be read.
const NOTHING: Second = Second { cells: 0, ent: 1.0, jump: 0.0 };

/// The first number for which something holds.
fn find(mut all: impl Iterator<Item = i64>, holds: impl Fn(i64) -> Answer<bool>) -> Answer<Option<i64>> {
    all.find_map(|t| holds(t).map(|v| v.then_some(t)).transpose()).transpose()
}

/// All the numbers for which something holds.
fn select(all: impl Iterator<Item = i64>, holds: impl Fn(i64) -> Answer<bool>) -> Answer<Vec<i64>> {
    all.filter_map(|t| holds(t).map(|v| v.then_some(t)).transpose()).collect()
}

/// The pictures of a chunk of a tape, with the second before it, and the second at which they begin.
fn chunk(lo: i64, duration: f64) -> (i64, Window) {
    let (first, end) = ((lo - 1).max(0), ((lo + CHUNK) as f64).min(duration) as i64);
    (first, window(first as f64, (end - first) as f64, (1, 1), Shape::Color))
}

/// Tells the films what the search for the closing titles will look at. Then the end of the file is read and decoded once, and not again
/// for every step. rows: the neighbours can be compared.
pub fn foresee(films: &dyn Films, file: usize, duration: f64, rows: bool) {
    let Some(from) = windows((duration * 1000.0).round_ties_even() as i64).next() else { return };
    let mut all = vec![glance(from / 1000)];
    if rows {
        all.push(late_window(duration).1);
    }
    let first = from / 1000 - BACK as i64;
    all.extend((first.max(0) / CHUNK * CHUNK..duration as i64).step_by(CHUNK as usize).take(FORESEEN).map(|lo| chunk(lo, duration).1));
    // The steps of walk_back() lie on the same places wherever it begins.
    let back = from as f64 / 1000.0 - BACK;
    all.extend((back >= 0.0).then(|| window(back, duration - back, STEP, Shape::Color)));
    films.expect(file, &all);
    films.expect(file, &body(duration));
}

/// One reading per second, fetched in chunks and kept.
pub struct Tape<'a> {
    films: &'a dyn Films,
    file: usize,
    duration: f64,
    logo: &'a [bool],
    /// Nothing: this second was asked for, and it is not there.
    data: RefCell<BTreeMap<i64, Option<Second>>>,
}

impl<'a> Tape<'a> {
    pub fn new(films: &'a dyn Films, file: usize, duration: f64, logo: &'a [bool]) -> Tape<'a> {
        Tape { films, file, duration, logo, data: RefCell::default() }
    }

    fn known(&self, t: i64) -> bool {
        matches!(self.data.borrow().get(&t), Some(Some(_)))
    }

    fn asked(&self, t: i64) -> bool {
        self.data.borrow().contains_key(&t)
    }

    /// Reads chunks, each with the second before it. A chunk can deliver one second too many, and then the earlier chunk counts, so the
    /// readings are the same in any order. After a chunk that fails nothing more is read.
    fn load(&self, chunks: &[i64]) -> Answer<()> {
        let end = |lo: i64| ((lo + CHUNK) as f64).min(self.duration) as i64;
        let new = |lo: i64| (lo..end(lo)).any(|t| !self.asked(t));
        let asked: Vec<_> = chunks.iter().filter(|&&lo| new(lo)).map(|&lo| (lo, chunk(lo, self.duration))).collect();
        self.films.expect(self.file, &asked.iter().take(FORESEEN).map(|a| a.1.1).collect::<Vec<_>>());
        asked.chunks(CHUNKS).try_for_each(|some| self.load_some(some))
    }

    /// chunks: where each begins, and the first second and the window to ask for.
    fn load_some(&self, chunks: &[(i64, (i64, Window))]) -> Answer<()> {
        let (mut fault, mut pictures, mut found) = (Ok(()), Vec::new(), Vec::new());
        for &(lo, (first, window)) in chunks {
            let chunk = match self.films.pictures(self.file, window) {
                Ok(chunk) => chunk,
                Err(e) => {
                    fault = Err(e);
                    break;
                }
            };
            let mut before: Option<Arc<Picture>> = None;
            for (t, picture) in (first..).zip(chunk) {
                if t >= lo && !self.known(t) {
                    let jump = before.map_or(0.0, |b| change(&b, &picture));
                    found.push((t, jump, entropy(&picture)));
                    pictures.push(picture.clone());
                }
                before = Some(picture);
            }
        }
        let maps = self.films.text_maps(&pictures)?;
        let mut data = self.data.borrow_mut();
        for ((t, jump, ent), map) in found.into_iter().zip(&maps) {
            data.entry(t).or_default().get_or_insert_with(|| Second { cells: cells(map, self.logo), ent, jump });
        }
        fault
    }

    fn at(&self, t: i64) -> Answer<Second> {
        if t < 0 || t as f64 >= self.duration {
            return Ok(self.data.borrow().get(&t).copied().flatten().unwrap_or(NOTHING));
        }
        if !self.asked(t) {
            self.load(&[t / CHUNK * CHUNK])?;
        }
        Ok(self.data.borrow_mut().entry(t).or_default().unwrap_or(NOTHING))
    }

    /// Reads a long stretch in one go. What fails here is left to at(): it reads one chunk after the other, only what is really needed,
    /// and reports the fault.
    fn fetch(&self, lo: i64, hi: i64) {
        let mut chunks: Vec<i64> = (lo.max(0)..hi).filter(|&t| (t as f64) < self.duration && !self.asked(t)).map(|t| t / CHUNK * CHUNK).collect();
        chunks.dedup();
        let _ = self.load(&chunks);
    }

    /// A credit card stays for more than one reading; a flicker of text on a face or a prop does not.
    fn steady(&self, t: i64) -> Answer<bool> {
        Ok(self.at(t)?.cells >= CARD && self.at(t - 1)?.cells.max(self.at(t + 1)?.cells) >= CARD)
    }

    fn plain(&self, t: i64) -> Answer<bool> {
        Ok(self.at(t)?.ent <= CARD_ENT)
    }

    /// Names that keep coming: `need` readings with text on a plain card within 20 seconds, or twice as many over a picture,
    /// because a sign in the story stays for some seconds too. Black, a dark shot or music alone prove nothing.
    pub fn has_card(&self, a: f64, b: f64, need: usize) -> Answer<bool> {
        let hits = select(a as i64..b as i64, |t| self.steady(t))?;
        for (k, t) in hits.iter().enumerate() {
            let near = hits[k..].iter().copied().take_while(|x| *x < t + 20);
            if near.clone().count() >= 2 * need || select(near, |x| self.plain(x))?.len() >= need {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A hard cut to a full picture without any text. Names over a montage keep some text on screen between the cuts.
    fn story_cut(&self, t: i64) -> Answer<bool> {
        let s = self.at(t)?;
        Ok(s.jump >= CUT && s.ent > CARD_ENT && s.cells < FAINT)
    }

    /// Text inside a scene (a map, a letter) can look like credits. When the closing music shared with the neighbours starts
    /// a little later and the story clearly goes on until then, use the card that belongs to the music.
    pub fn follow_music(&self, card: f64, runs: &[Music]) -> Answer<f64> {
        if runs.iter().any(|r| r.near(card)) {
            return Ok(card);
        }
        let Some(music) = runs.iter().find(|r| r.share >= 0.6 && 20.0 < r.from - card && r.from - card <= 120.0) else { return Ok(card) };
        // The music marks the place, so the first story cut ends the walk.
        let later = self.first_card(music.from, 40, 0)?;
        if !self.has_card(later, later + 40.0, 6)? {
            // Only music there, no credits.
            return Ok(card);
        }
        let between = card as i64 + 1..later as i64;
        let (mut pause, mut longest, mut names) = (0, 0, 0);
        for t in between.clone() {
            let name = self.at(t)?.cells >= FAINT;
            names += usize::from(name);
            pause = if name { 0 } else { pause + 1 };
            longest = longest.max(pause);
        }
        if longest < 6 && names as f64 >= 0.6 * between.clone().count() as f64 {
            // Names all the way, over pictures that change: the credits already run.
            return Ok(card);
        }
        let cuts = select(between, |t| self.story_cut(t))?.len();
        Ok(if later > card && cuts >= 2 { later } else { card })
    }

    /// The title often fades in over its own background: go back to the cut that opened that shot.
    pub fn shot_start(&self, first: i64) -> Answer<i64> {
        let mut calm = Vec::new();
        for t in ((first - 6).max(0)..=first).rev() {
            let jump = self.at(t)?.jump;
            if jump >= 15.0 && jump >= 2.5 * if calm.is_empty() { 0.0 } else { median(&calm) } {
                return Ok(t);
            }
            calm.push(jump);
        }
        Ok(first)
    }

    /// Text over a picture that ends at `t` and was there for a few seconds only. Before a black gap that is a sign in the last
    /// shot (a door plate, a number on the floor). Names over the last scene go on for longer.
    /// back: how many seconds before `t` are searched for more names. Text on the far side of several story cuts is another sign.
    pub fn brief_sign(&self, t: i64, back: i64) -> Answer<bool> {
        let (mut names, mut cuts) = (0, 0);
        for x in ((t - back).max(0)..=t).rev() {
            cuts += usize::from(self.story_cut(x)?);
            if cuts > MAX_CUTS {
                break;
            }
            names += i64::from(self.steady(x)?);
        }
        Ok(!self.plain(t)? && names < ROLL)
    }

    /// Text of the last scene itself (the clock of a security camera, a video tape, signs in quick shots): a few seconds of it, then a
    /// hard cut to a plain card. The text can be gone up to two seconds before that cut. Return the second of the cut, or None.
    fn last_scene_text(&self, t: i64) -> Answer<Option<i64>> {
        if self.plain(t)? {
            return Ok(None);
        }
        let Some(cut) = find(t + 1..t + 4, |x| self.plain(x))? else { return Ok(None) };
        Ok((self.at(cut)?.jump >= CUT && self.brief_sign(cut - 1, 30)?).then_some(cut))
    }

    /// The first detector can start on such text: go on to the card that follows it.
    pub fn past_last_scene(&self, t: i64, limit: i64) -> Answer<i64> {
        let mut last = t;
        while self.steady(last + 1)? && self.last_scene_text(last)?.is_none() {
            last += 1;
        }
        let Some(cut) = self.last_scene_text(last)? else { return Ok(t) };
        Ok(find(cut..limit, |x| self.steady(x))?.unwrap_or(t))
    }

    /// Black that is not quite black in the file (a raised level, some noise): nearly plain, no text, and the next second is the same.
    pub fn still_black(&self, t: i64) -> Answer<bool> {
        let s = self.at(t)?;
        Ok(s.ent <= BLACK_ENT || (s.ent <= 0.2 && s.cells < FAINT && self.at(t + 1)?.jump < 2.0))
    }

    /// Second of the first credit card in the sequence around `start`.
    ///
    /// reach: how far ahead the first card may be. max_cuts: story cuts allowed between two cards of one sequence.
    pub fn first_card(&self, start: f64, reach: i64, max_cuts: usize) -> Answer<f64> {
        let begin = start as i64;
        // The first detector can fire a little early on a prop or a logo: move on to the first real card.
        // A plain card right there is already the start, even when its lettering is too unusual for the text model.
        let mut ahead = find(begin..begin + 3, |t| self.plain(t))?;
        if ahead.is_none()
            && let Some(t) = find(begin..begin + reach, |t| self.steady(t))?
        {
            ahead = Some(self.past_last_scene(t, begin + reach)?);
        }
        let Some(ahead) = ahead else { return Ok(start) };
        let (mut first, mut t) = (ahead, ahead - 1);
        let (mut black, mut story, mut cuts) = (0, 0, 0);
        while t as f64 >= (start - MAX_BACK).max(0.0) {
            if self.steady(t)? {
                let gap = black + usize::from(first == ahead && self.at(first)?.ent <= BLACK_ENT);
                if cuts > max_cuts || (gap >= 2 && self.plain(first)? && self.brief_sign(t, ROLL + 3)?) || self.last_scene_text(t)?.is_some() {
                    break;
                }
                (first, black, story, cuts) = (t, 0, 0, 0);
            } else if self.at(t)?.ent <= BLACK_ENT {
                black += 1;
            } else {
                story += 1;
                cuts += usize::from(self.story_cut(t)?);
            }
            // Story on the far side of a black gap is the end of the episode, so signs in it are not followed.
            if first - t > BRIDGE || (black >= 2 && story > 2) {
                break;
            }
            t -= 1;
        }
        // The first name fades or scrolls in: follow the faint text that touches the first card.
        let touch = first - 1;
        for t in ((touch - 2).max(0)..=touch).rev() {
            // Something in the last shot of the story: the card came with a cut.
            if self.at(t)?.cells < FAINT || (!self.plain(t)? && self.at(t + 1)?.jump >= CUT) {
                break;
            }
            first = t;
        }
        // Names over quick drawings change with every second. When text runs back to a still black gap, that gap is where they began.
        let mut lead = first;
        while lead > 0 && first - lead < 4 && self.at(lead - 1)?.cells >= FAINT {
            lead -= 1;
        }
        let bare = |x: i64| Ok(self.at(x)?.cells < FAINT && self.plain(x)?);
        if 1 < lead && lead < first && self.at(lead - 1)?.jump < 2.0 && bare(lead - 1)? && bare(lead - 2)? {
            first = lead;
        }
        if !self.plain(first)? {
            // A card on black has no background shot of its own.
            first = self.shot_start(first)?;
        }
        // The plain or black gap that leads into the card belongs to the credits.
        let touch = first - 1;
        for t in ((touch - BRIDGE + 1).max(0)..=touch).rev() {
            if !(self.still_black(t)? || (touch - t < 3 && self.plain(t)?)) {
                break;
            }
            first = t;
        }
        Ok(first as f64)
    }

    /// Nothing but plain cards or black between the two times: the credits already run, and the shared picture is just the
    /// first card that is the same in every episode (the cast before it changes).
    pub fn only_cards(&self, card: f64, at: f64) -> Answer<bool> {
        let span = card as i64 + 1..at as i64;
        Ok(!span.is_empty() && find(span, |t| Ok(!self.plain(t)?))?.is_none())
    }

    /// The first names can differ in every episode (guests), so the shared picture begins after them. When plain cards with names run
    /// right up to `at`, return the second at which they begin, with the black in front of them. Else `at`.
    pub fn names_before(&self, at: f64) -> Answer<f64> {
        let mut t = at as i64;
        while t > 0 && at - (t as f64) < MAX_BACK && self.plain(t - 1)? {
            t -= 1;
        }
        let (mut names, mut first) = (0, at as i64);
        for x in (t..at as i64).rev() {
            if first - x > if names > 0 { BRIDGE } else { 6 } {
                // A long stretch without names: what is before it is another text, an epilogue.
                break;
            }
            if self.steady(x)? {
                names += 1;
                first = x;
            }
        }
        if names < 3 {
            return Ok(at);
        }
        let mut t = first;
        while t > 0 && first - t < BRIDGE && self.still_black(t - 1)? {
            t -= 1;
        }
        Ok(t as f64)
    }

    fn story(&self, t: i64) -> Answer<bool> {
        let s = self.at(t)?;
        Ok(s.cells < FAINT && s.ent > CARD_ENT)
    }

    /// Text in two readings running, also when it is hard to read.
    fn written(&self, t: i64) -> Answer<bool> {
        Ok(self.at(t)?.cells.min(self.at(t - 1)?.cells.max(self.at(t + 1)?.cells)) >= FAINT)
    }

    /// First name after a scene, or None. Names that are never clear count from ROLL seconds on; less may be a sign in the story.
    pub fn next_card(&self, start: f64, end: f64) -> Answer<Option<i64>> {
        let (start, end) = (start as i64, end as i64);
        let clear = find(start..end, |t| self.steady(t))?;
        let faint = select(start..clear.unwrap_or(end), |t| self.written(t))?;
        Ok(if faint.len() as i64 >= ROLL { faint.first().copied() } else { clear })
    }

    /// First second of a scene after the first name, or None: 6 seconds of picture without text, 4 when no text comes after it.
    /// `weak` readings in it may say something else (a flicker of text, a dim picture). A pause between two names can look the same.
    /// The marker stops there too: then some names stay on screen, but no story is skipped.
    pub fn first_scene(&self, start: f64, end: f64, weak: usize) -> Answer<Option<f64>> {
        const LEAST: i64 = 6;
        let closing = end >= self.duration - 1.0;
        let (begin, mut end) = (start as i64, end as i64);
        if closing {
            // Up to the last picture that could be read, without the black that closes the file.
            self.at(self.duration as i64 - 1)?;
            let last = self.data.borrow().iter().rev().find(|(t, s)| s.is_some() && **t as f64 >= self.duration - CHUNK as f64).map(|(t, _)| *t);
            end = last.unwrap_or(end - 1) + 1;
            while (end - 1) as f64 > start && self.at(end - 1)?.cells < FAINT && self.at(end - 1)?.ent <= BLACK_ENT {
                end -= 1;
            }
        }
        // All of it is needed in the next line.
        self.fetch(begin, end);
        let text = select(begin..end, |t| Ok(self.at(t)?.cells >= FAINT))?.last().copied().unwrap_or(-1);
        // A picture before the first name is its background; plain cards may be unreadable names.
        let (mut from, mut run) = (begin, 0);
        for t in begin..end {
            run = if self.story(t)? { 0 } else { run + 1 };
            if self.written(t)? || run == ROLL {
                from = t;
                break;
            }
        }
        let (mut first, mut misses): (Option<i64>, Vec<i64>) = (None, Vec::new());
        for t in from..end {
            if self.steady(t)? {
                if let Some(f) = first.filter(|f| t - f >= LEAST) {
                    // The weak reading was the last one of the scene.
                    return Ok(Some(f as f64));
                }
                first = None;
                misses.clear();
                continue;
            }
            if self.story(t)? {
                first = first.or(Some(t));
            } else if first.is_some() {
                misses.push(t);
                if misses.len() > weak {
                    // One too many: the scene can only have begun after the oldest of them.
                    let run = 1 + misses.windows(2).take_while(|w| w[1] == w[0] + 1).count();
                    let next = misses[run - 1] + 1;
                    misses.drain(..run);
                    first = (next <= t).then_some(next);
                }
            }
            let last = closing && t == end - 1;
            if let Some(f) = first
                && (last || self.story(t)?)
                && t - f + 1 >= if last || t > text { 4 } else { LEAST }
            {
                return Ok(Some(f as f64));
            }
        }
        Ok(None)
    }
}

/// How evenly the levels of a picture are spread: 0 = one colour, 1 = noise.
fn entropy(picture: &Picture) -> f64 {
    picture.sight().map_or(1.0, |s| s.entropy)
}

/// How much two pictures differ, in grey levels.
fn change(a: &Picture, b: &Picture) -> f64 {
    let (Some(a), Some(b)) = (a.sight(), b.sight()) else { return 0.0 };
    let (a, b) = (&a.small, &b.small);
    a.iter().zip(b.iter()).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>() as f64 / a.len() as f64
}

/// So many seconds are looked at in one go on the way back, a picture every two seconds.
const BACK: f64 = 60.0;
const STEP: (i64, i64) = (1, 2);

/// Small dense rolls on a plain card start long before the first detector notices them: follow the plain cards back.
pub fn walk_back(films: &dyn Films, file: usize, start: f64) -> Answer<f64> {
    let mut seen: Vec<(f64, Option<Arc<Picture>>)> = Vec::new();
    let (mut t, mut stop) = (start, false);
    while !stop && start - t < MAX_BACK && t > 0.0 {
        let lo = (t - BACK).max(0.0);
        let fs = films.pictures(file, window(lo, t - lo, STEP, Shape::Color))?;
        if fs.is_empty() {
            break;
        }
        for (k, f) in fs.iter().enumerate().rev() {
            seen.push((lo + k as f64 * 2.0, (entropy(f) <= CARD_ENT).then(|| f.clone())));
            if seen.len() >= 3 && seen[seen.len() - 3..].iter().all(|s| s.1.is_none()) {
                // 6 s of story ends the walk.
                stop = true;
                break;
            }
        }
        t = lo;
    }
    let cards: Vec<(f64, &Arc<Picture>)> = seen.iter().filter_map(|(at, f)| f.as_ref().map(|f| (*at, f))).collect();
    if cards.len() < 3 {
        return Ok(start);
    }
    let sample: Vec<_> = cards.iter().step_by((cards.len() / 40).max(1)).collect();
    let maps = films.text_maps(&sample.iter().map(|(_, f)| (*f).clone()).collect::<Vec<_>>())?;
    let texty: Vec<f64> = sample.iter().zip(&maps).filter(|(_, m)| count(m.iter().copied()) >= 4).map(|((at, _), _)| *at).collect();
    if texty.len() < 2 || (texty.len() as f64) < 0.3 * sample.len() as f64 {
        // A dark scene, not a roll.
        return Ok(start);
    }
    let first = crate::num::min(texty);
    let mut lead = first;
    for (at, f) in &seen {
        // Include the black gap that leads into the first card.
        if *at < lead && lead - at <= 2.1 && f.is_some() && first - at <= 6.0 {
            lead = *at;
        }
    }
    Ok(lead)
}

pub fn find_credits(films: &dyn Films, file: usize, duration: f64) -> Answer<Option<Found>> {
    let segments = detect(films, file, duration)?;
    // A scene after the credits gives two; the last one ends the video.
    Ok(segments.last().map(|&(start, end)| Found {
        start: round3(start),
        end: round3(end),
        confidence: "high",
        method: "plex-style".into(),
        more: More::Segments(segments.iter().map(|&(a, b)| (round3(a), round3(b))).collect()),
    }))
}

/// Do at least half of the neighbours show text in the same places at the same moment? Then the card is a real one
/// (a title over the last picture of each episode), not a sign in the story.
pub fn same_text(films: &dyn Films, file: usize, at: f64, partners: &[Pair], logo: &[bool]) -> Answer<bool> {
    let ask = |at: f64| window(at + 0.5, 3.0, (1, 1), Shape::Color);
    for p in partners {
        films.expect(p.file, &[ask(at + p.shift)]);
    }
    let mine: Vec<Vec<bool>> = films.text_maps(&films.pictures(file, ask(at))?)?.iter().map(|m| without(m, logo)).collect();
    let mut agree = 0;
    for p in partners {
        let theirs = films.text_maps(&films.pictures(p.file, ask(at + p.shift))?)?;
        agree += usize::from(mine.iter().zip(&theirs).any(|(m, t)| {
            let size = count(m.iter().copied());
            size >= CARD && both(m, &grow(t, MAP.0, MAP.1, 2)) as f64 >= 0.5 * size as f64
        }));
    }
    Ok(agree as f64 >= (partners.len() as f64 / 2.0).max(2.0))
}

/// Lights out of focus, water or leaves can look like text to the model, but only for a moment at a time. Names stay, or they
/// roll on and are as many a quarter of a second later. A plain card is never doubted.
pub fn flickers(films: &dyn Films, file: usize, start: f64, end: f64, logo: &[bool]) -> Answer<bool> {
    let fs = films.pictures(file, window(start, (end - start).min(26.0), (4, 1), Shape::Color))?;
    if fs.len() < 12 || median(&fs.iter().map(|f| entropy(f)).collect::<Vec<_>>()) <= CARD_ENT {
        return Ok(false);
    }
    let cells: Vec<usize> = films.text_maps(&fs)?.iter().map(|m| cells(m, logo)).collect();
    let alike: Vec<f64> = cells.windows(2).filter(|w| w[0] >= CARD).map(|w| w[0].min(w[1]) as f64 / w[0].max(w[1]) as f64).collect();
    // One or two weak readings prove nothing.
    Ok(alike.len() >= 5 && percentile(&alike, 25.0) < 0.35)
}

/// A stretch of end audio shared with the neighbours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Music {
    pub from: f64,
    pub to: f64,
    /// Which part of them shares it.
    pub share: f64,
}

impl Music {
    fn near(&self, t: f64) -> bool {
        (self.from - t).abs() <= 20.0 || (self.from <= t && t <= self.to)
    }
}

/// What titled_credits() works with.
struct Look<'a> {
    films: &'a dyn Films,
    file: usize,
    duration: f64,
    runs: &'a [Music],
    me: Option<&'a Heard>,
    near: &'a [Heard],
    tape: Tape<'a>,
    /// Where the first detector put the start, or nothing.
    raw: Option<f64>,
    start: f64,
    /// Where the closing music ends.
    music: f64,
}

/// A stretch of names.
struct Part {
    from: f64,
    to: f64,
    why: &'static str,
}

impl Look<'_> {
    /// Start of the shared closing sequence when it is a better answer than `card`, else None.
    fn closing_picture(&self, me: &Heard, card: f64) -> Answer<Option<f64>> {
        let (films, file) = (self.films, self.file);
        let Some((at, partners)) = shared_start(films, file, self.duration, me, self.near, self.raw.unwrap_or(self.start))? else { return Ok(None) };
        let tape = Tape::new(films, file, self.duration, self.tape.logo);
        if at > card + 0.5 && (tape.only_cards(card, at)? || same_text(films, file, card, &partners, tape.logo)?) {
            return Ok(None);
        }
        let at = tape.names_before(at)?;
        let (t, _) = snap(films, file, at, Side::Start, self.duration)?;
        // Later is the end of a slow fade of the last picture.
        Ok(Some(if (-0.6..=1.0).contains(&(t - at)) { t } else { at }))
    }

    /// alone: only the music speaks for this place, so without a shared picture it takes a real roll of names.
    fn finish(&self, card: f64, method: &str, mut end: f64, alone: bool, report: &mut dyn FnMut(Fault)) -> Answer<Option<Found>> {
        let (tape, raw, duration) = (&self.tape, self.raw, self.duration);
        let mut shared = None;
        if let Some(me) = self.me.filter(|_| self.near.len() >= 2) {
            // A neighbour that cannot be read must not cost credits found on this file.
            shared = self.closing_picture(me, card).unwrap_or_else(|e| noted(e, report));
        }
        let alone = alone && shared.is_none();
        if raw.is_none() && alone && card > self.music {
            return Ok(None);
        }
        let begin = match shared {
            Some(t) => (t, "shared picture"),
            None => snap(self.films, self.file, card, Side::Start, duration)?,
        };
        if end - begin.0 < 3.0 && tape.has_card(begin.0, begin.0 + 20.0, 3)? {
            end = duration;
        }
        let (mut best, mut pieces) = (Part { from: 0.0, to: 0.0, why: "" }, 0);
        // Names that are hard to read look like a scene with weak readings: look again.
        for weak in [1, 0] {
            let mut parts = self.parts(begin, &mut end, weak)?;
            pieces = parts.len();
            best = parts.swap_remove(argmax(parts.iter().map(|p| p.to - p.from)));
            if best.to - best.from >= 3.0 || alone {
                break;
            }
        }
        let Part { from: t, to: stop, why } = best;
        if stop - t < if alone { ROLL_ } else { 3.0 } {
            // A card of a moment with the story going on after it.
            return Ok(None);
        }
        if alone {
            // The same music may play under a scene with a sign or two.
            let span = t as i64..stop as i64;
            let names = select(span.clone(), |x| tape.steady(x))?.len() as i64;
            let cards = select(span.clone(), |x| Ok(tape.steady(x)? || tape.plain(x)?))?.len();
            if names < ROLL || (cards as f64) < 0.6 * span.count() as f64 {
                return Ok(None);
            }
        }
        let agree = self.runs.iter().any(|r| r.near(t));
        Ok(Some(Found {
            start: round3(t),
            end: round3(stop),
            confidence: if agree && raw.is_some() && pieces == 1 { "high" } else { "medium" },
            method: format!("{method}+{why}"),
            more: More::PlexStyle(raw),
        }))
    }

    /// The stretches of names from `begin` on. After a sign, or one name before a long pause, it goes on to the next card.
    fn parts(&self, begin: (f64, &'static str), end: &mut f64, weak: usize) -> Answer<Vec<Part>> {
        let (tape, duration) = (&self.tape, self.duration);
        let (mut parts, (mut t, mut why)) = (Vec::new(), begin);
        loop {
            let scene = tape.first_scene(t, *end, weak)?;
            let stop = scene.unwrap_or(*end);
            parts.push(Part { from: t, to: stop, why });
            let long = stop - t >= ROLL_;
            let Some(scene) = scene else { return Ok(parts) };
            if long && !flickers(self.films, self.file, t, stop, tape.logo)? {
                return Ok(parts);
            }
            let Some(after) = tape.next_card(scene, if long { duration } else { *end })? else { return Ok(parts) };
            let mut after = after as f64;
            if long {
                if !tape.has_card(after, after + 40.0, 3)? || (select(after as i64..after as i64 + 40, |x| tape.steady(x))?.len() as i64) < ROLL {
                    // A logo or a sign is no reason to give up what was found.
                    return Ok(parts);
                }
                // No names at all, so it does not count against the real ones.
                parts.pop();
                *end = duration;
                // With the black in front of the real first card.
                after = scene.max(tape.first_card(after, 40, MAX_CUTS)?);
            }
            (t, why) = snap(self.films, self.file, after, Side::Start, duration)?;
            t = t.max(scene);
        }
    }
}

/// A step that only improves the answer failed.
fn noted<T>(e: Fault, report: &mut dyn FnMut(Fault)) -> Option<T> {
    report(e);
    None
}

/// What the sound of the neighbours says about the end of a file.
#[derive(Clone, Copy, Default)]
pub struct Ends<'a> {
    /// Stretches of end audio shared with the neighbours.
    pub runs: &'a [Music],
    /// The end audio of this file.
    pub me: Option<&'a Heard>,
    /// The same of each neighbour that has a sound track.
    pub near: &'a [Heard],
}

impl Ends<'_> {
    /// Tells the films where the picture of the neighbours will be compared when the names begin about here.
    fn expect(&self, films: &dyn Films, file: usize, duration: f64, start: f64) {
        if let Some(me) = self.me.filter(|_| self.near.len() >= 2) {
            expect_start(films, file, duration, me, self.near, start);
        }
    }
}

/// What titled_credits() finds, or the closing montage when that begins earlier or nothing else was found.
/// others: the neighbours whose picture can be compared, also those without sound. report: called with every error of the steps that only
/// improve the answer. Such an error must not cost the answer itself.
pub fn refined_credits(
    films: &dyn Films,
    file: usize,
    duration: f64,
    ends: Ends<'_>,
    others: &[usize],
    report: &mut dyn FnMut(Fault),
) -> Answer<Option<Found>> {
    // The names will most likely begin with the last music the neighbours have too.
    if let Some(last) = ends.runs.last() {
        ends.expect(films, file, duration, last.from);
    }
    // The end of the file is read for the montage while the names are looked for.
    let (got, ahead) = crew::scope(|scope| {
        let ahead = (others.len() >= 2).then(|| scope.spawn(|| late_rows(films, file)));
        (titled_credits(films, file, duration, ends, report), ahead.map(|a| a.join().unwrap_or_else(|e| std::panic::resume_unwind(e))))
    });
    let got = got?;
    // Not tried again when it failed.
    let row = match ahead {
        Some(Err(e)) => noted(e, report),
        _ => montage(films, file, duration, others, got.as_ref().map(|g| g.start), report).unwrap_or_else(|e| noted(e, report)),
    };
    let Some((start, mut end)) = row else {
        let Some(mut got) = got else { return Ok(None) };
        if let Some(crew) = behind_the_scenes(films, file, got.start).unwrap_or_else(|e| noted(e, report)) {
            got.start = round3(crew);
            got.method += "+behind the scenes";
        }
        return Ok(Some(got));
    };
    if let Some(got) = &got {
        let gap = got.start - end;
        if gap <= 0.0
            || (gap <= 5.0
                && !scene_between(films, file, end, got.start).unwrap_or_else(|e| {
                    report(e);
                    true
                }))
        {
            // The names begin inside the row, or follow without a scene in between.
            end = end.max(got.end);
        }
    }
    // What follows the montage can be a preview, but also a last scene, so the marker stops there.
    let raw = got.and_then(|g| if let More::PlexStyle(raw) = g.more { raw } else { None });
    Ok(Some(Found { start: round3(start), end: round3(end), confidence: "high", method: "closing montage".into(), more: More::PlexStyle(raw) }))
}

fn titled_credits(films: &dyn Films, file: usize, duration: f64, ends: Ends<'_>, report: &mut dyn FnMut(Fault)) -> Answer<Option<Found>> {
    let (mut method, mut music) = (String::from("picture"), 0.0);
    let (raw, start, end) = match detect(films, file, duration)?.last() {
        Some(&(raw, end)) => {
            ends.expect(films, file, duration, raw);
            let start = walk_back(films, file, raw)?;
            if start < raw {
                method += "+walk-back";
            }
            (Some(raw), start, end)
        }
        None => {
            let Some(late) = ends.runs.iter().rfind(|r| r.share >= 0.6 && r.from > duration * 0.8) else { return Ok(None) };
            method = "audio".into();
            music = late.to;
            (None, late.from, if duration - music < 15.0 { duration } else { music })
        }
    };
    let logo = logo_mask(films, file, duration)?;
    let tape = Tape::new(films, file, duration, &logo);
    let mut card = tape.first_card(start, if raw.is_some() { 40 } else { 90 }, MAX_CUTS)?;
    if raw.is_none()
        && let Some(text) = find(card as i64..music as i64 + 3, |t| tape.steady(t))?
        && text as f64 - card > BRIDGE as f64
    {
        // A dark shot where the music starts is not the card.
        card = tape.first_card(text as f64, 40, MAX_CUTS)?;
    }
    if (card - start).abs() > 1.0 {
        method += "+cards";
    }
    let look = Look { films, file, duration, runs: ends.runs, me: ends.me, near: ends.near, tape, raw, start, music };
    if raw.is_some() {
        let later = look.tape.follow_music(card, ends.runs)?;
        if later > card
            && let Some(found) = look.finish(later, &format!("{method}+music"), duration, true, report)?
        {
            return Ok(Some(found));
        }
    }
    if let Some(found) = look.finish(card, &method, end, raw.is_none(), report)? {
        return Ok(Some(found));
    }
    match raw {
        Some(raw) if card < raw - 1.0 => look.finish(raw, "picture", end, false, report),
        _ => Ok(None),
    }
}
