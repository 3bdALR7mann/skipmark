//! One file in, the times of its opening and its closing titles out.
//!
//! Episodes: compares the file with its neighbours in the same folder/season (repeated audio) and reads the picture.
//! Single videos and films: end credits only, from the picture.
use crate::cache::{Cache, files, stamp};
use crate::credits::{Ends, Music, find_credits, foresee, refined_credits};
use crate::crew;
use crate::films::{Answer, Fault, Films, Found, More};
use crate::intro::Sound;
use crate::io::{UNREADABLE, lock};
use crate::json::{Value, map};
use crate::library::{Reel, Reels, Shelf};
use crate::model::Model;
use crate::names::{cut, neighbours};
use crate::num::round3;
use crate::opening::{Near, find_opening, tail_runs};
use crate::paths::{absolute, name};
use crate::plex::windows;
use crate::pool;
use crate::power::Power;
use crate::shared::Heard;
use crate::slides::late_rows;
use crate::sys::{drive, moved, survive};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// What is asked for.
#[derive(Clone, Copy, Debug)]
pub struct Wish {
    /// Ignore what is remembered.
    pub force: bool,
    pub intros: bool,
    pub credits: bool,
    /// Move the credits start to the first card instead of keeping the Plex-style answer.
    pub refine: bool,
    /// The answer does not depend on it.
    pub power: Power,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The file is not the one that was read any more: the times found belong to the old one.
    Replaced,
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Failure::Replaced => "the file was replaced while it was read, try again",
            Failure::Other(text) => text,
        })
    }
}

impl From<Fault> for Failure {
    fn from(e: Fault) -> Failure {
        Failure::Other(e.text)
    }
}

pub struct Engine {
    cache: Cache,
    shelf: Shelf,
    model: Model,
    /// One heavy analysis at a time.
    one: Mutex<()>,
}

/// What an answer is made from, and where it is kept.
struct Places {
    /// The neighbours to compare with.
    near: Vec<String>,
    /// What the names of the files below are made from.
    files: String,
    /// The file of the complete answer.
    full: PathBuf,
    /// The file of this one.
    store: PathBuf,
    /// Those of older answers it replaces.
    older: Vec<PathBuf>,
}

/// The two parts of an answer: opening, closing titles.
type Parts = [bool; 2];

/// What went wrong on the way, and whether it can have cost a part of the answer.
struct Notes {
    all: Vec<String>,
    sure: bool,
    /// Parts of the answer that a passing fault may have cost.
    shaky: Parts,
}

/// The same place of a file could not be read a second time.
const GONE: &str = "a part of the file cannot be read any more";

/// A damaged file stays damaged. Anything else (busy, network, not finished) may be gone at the next try.
fn lasting(problem: &str) -> bool {
    ["Invalid data", "moov atom not found", "EBML header parsing failed", "ended prematurely", GONE].iter().any(|w| problem.contains(w))
}

impl Notes {
    fn add(&mut self, label: &str, fault: &Fault, parts: Parts) {
        if !fault.silent && !lasting(&fault.text) {
            self.sure = false;
            self.shaky = [self.shaky[0] | parts[0], self.shaky[1] | parts[1]];
        }
        let note = format!("{label}{}", cut(&fault.text, 160));
        if !self.all.contains(&note) {
            self.all.push(note);
        }
    }

    /// The value, or nothing and a note. One broken file or track must not stop the rest.
    fn take<T>(&mut self, label: &str, answer: Answer<T>, parts: Parts) -> Option<T> {
        answer.map_err(|e| self.add(label, &e, parts)).ok()
    }
}

const INTRO: Parts = [true, false];
const CREDITS: Parts = [false, true];

const MISTAKE: &str = "a mistake in the program, the messages say where";

/// What the work says. A mistake of this program in it costs no more than any other fault.
fn attempt<T>(work: impl FnOnce() -> Answer<T>) -> Answer<T> {
    survive(work).unwrap_or_else(|| Err(Fault::new(MISTAKE)))
}

/// Waits for the thread. When it died, so does this one.
fn join<T>(handle: crew::Handle<T>) -> T {
    handle.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
}

/// Runs a detector and collects the faults it can live with.
fn listened<T>(work: impl FnOnce(&mut dyn FnMut(Fault)) -> Answer<T>) -> (Answer<T>, Vec<Fault>) {
    let mut faults = Vec::new();
    (attempt(|| work(&mut |e| faults.push(e))), faults)
}

fn times(found: &Found) -> Value {
    let mut out = map([
        ("start", found.start.into()),
        ("end", found.end.into()),
        ("confidence", found.confidence.into()),
        ("method", found.method.as_str().into()),
    ]);
    match &found.more {
        More::Nothing => {}
        More::CardEnd(t) => out.set("card_end", (*t).into()),
        More::Segments(all) => out.set("segments", Value::List(all.iter().map(|&(a, b)| vec![a, b].into()).collect())),
        More::PlexStyle(raw) => out.set("plex_style", (*raw).into()),
    }
    out
}

/// The same answer with an opening that also covers the quotation or the name of the episode on black that follows it.
pub fn past_card(mut answer: Value) -> Value {
    if let Some(intro) = answer.get("intro")
        && let Some(end) = intro.get("card_end").filter(|e| e.is_something()).cloned()
    {
        let mut intro = intro.clone();
        intro.set("end", end);
        answer.set("intro", intro);
    }
    answer
}

impl Engine {
    pub fn new(cache: Cache, model: Model) -> Engine {
        Engine { cache, shelf: Shelf::default(), model, one: Mutex::new(()) }
    }

    pub fn model(&self) -> &Model {
        &self.model
    }

    /// Is a film being looked at?
    pub fn is_busy(&self) -> bool {
        self.one.try_lock().is_err()
    }

    fn places(&self, path: &str, wish: Wish, trouble: &mut Vec<String>) -> Places {
        let wanted = wish.intros || (wish.refine && wish.credits);
        let near = neighbours(path, trouble);
        if !wanted {
            trouble.clear();
        }
        let files = files(path, &near);
        let [full, first, last] = ["", "i", "c"].map(|part| self.cache.answer_file(&files, wish.refine, part));
        let (store, older) = if wish.intros && wish.credits {
            (full.clone(), vec![first, last])
        } else {
            (if wish.intros { first } else { last }, if wish.force { vec![full.clone()] } else { Vec::new() })
        };
        Places { near: if wanted { near } else { Vec::new() }, files, full, store, older }
    }

    fn known(&self, places: &Places, wish: Wish) -> Option<Value> {
        if wish.force { None } else { self.cache.answer(&[&places.full, &places.store]) }
    }

    /// Would `analyze` answer from memory? If not, how long would it listen to the neighbours: 0 = not at all, 1 = they are on a quick
    /// disk, 2 = long.
    pub fn knows(&self, path: &str, wish: Wish) -> (bool, i64) {
        let path = absolute(path);
        let places = self.places(&path, wish, &mut Vec::new());
        let is_known = self.known(&places, wish).is_some();
        let part = if wish.credits { if wish.intros { "" } else { "c" } } else { "i" };
        let is_quiet = is_known || places.near.is_empty() || self.cache.has_heard(&places.files, wish.refine, part);
        (is_known, if is_quiet { 0 } else { 2 - i64::from(drive(path.as_ref()).quick) })
    }

    pub fn analyze(&self, path: &str, wish: Wish) -> Result<Value, Failure> {
        let path = absolute(path);
        if let Some(answer) = self.known(&self.places(&path, wish, &mut Vec::new()), wish) {
            return Ok(answer);
        }
        let _one = lock(&self.one);
        moved();
        // The wait can be long: a file may have changed, or was asked for twice.
        let mut trouble = Vec::new();
        let places = self.places(&path, wish, &mut trouble);
        if let Some(answer) = self.known(&places, wish) {
            return Ok(answer);
        }
        moved();
        wish.power.begin();
        self.model.prepare();
        pool::prepare();
        let mut answer = survive(|| self.work(&path, wish, &places, trouble.clone(), &[]));
        let bad = self.shelf.faulty();
        if self.shelf.rest() {
            // A part of a file could not be read, and nobody knows what that has changed: once more from the beginning.
            answer = survive(|| self.work(&path, wish, &places, trouble, &bad));
            self.shelf.rest();
        }
        answer.unwrap_or_else(|| Err(Failure::Other(MISTAKE.into())))
    }

    /// bad: what could not be read the last time.
    fn work(&self, path: &str, wish: Wish, places: &Places, trouble: Vec<String>, bad: &[(String, u64)]) -> Result<Value, Failure> {
        let read = stamp(path);
        let same = || if stamp(path) == read { Ok(()) } else { Err(Failure::Replaced) };
        let me = match self.shelf.reel(path, &self.model) {
            Ok(me) => me,
            Err(e) => return Err(same().err().unwrap_or(e.into())),
        };
        // The closing music is wanted.
        let ends = wish.refine && wish.credits;
        let compared = [wish.intros, ends]; // these need the neighbours
        let (undisturbed, near) = (trouble.is_empty(), places.near.len());
        let mut notes = Notes { all: trouble, sure: undisturbed, shaky: if undisturbed { [false; 2] } else { compared } };
        let duration = me.duration;

        let (intro, credits) = crew::scope(|scope| {
            // The end of this file is needed whatever the neighbours say.
            if wish.credits {
                let (alone, rows) = (Arc::new(Reels { files: vec![me.clone()], model: self.model.clone() }), ends && near >= 2);
                if wish.refine {
                    survive(|| foresee(&*alone, 0, duration, rows));
                }
                if rows {
                    let alone = alone.clone();
                    scope.spawn(move || drop(survive(|| late_rows(&*alone, 0))));
                }
                let from = windows((duration * 1000.0).round_ties_even() as i64).next();
                scope.spawn(move || drop(survive(|| from.map(|from| alone.readings(0, from / 1000)))));
            }
            let opened: Vec<_> = places.near.iter().map(|f| scope.spawn(|| attempt(|| self.shelf.reel(f, &self.model)))).collect();
            let opened: Vec<Answer<Arc<Reel>>> = opened.into_iter().map(join).collect();
            let files: Vec<Arc<Reel>> = std::iter::once(me).chain(opened.iter().flatten().cloned()).collect();
            let others: Vec<usize> = (1..files.len()).collect();
            let reels = Arc::new(Reels { files, model: self.model.clone() });

            // The sound of all files, the ends first: the titles take longer than the opening.
            let compare = near > 0;
            let tails: Vec<_> = reels.files.iter().filter(|_| ends && compare).map(|r| (r.clone(), &self.cache)).collect();
            let tails: Vec<_> = tails.into_iter().map(|(r, cache)| scope.spawn(move || attempt(|| r.tail(cache)))).collect();
            let heads: Vec<_> = reels.files.iter().filter(|_| wish.intros && compare).map(|r| (r.clone(), &self.cache)).collect();
            let heads: Vec<_> = heads.into_iter().map(|(r, cache)| scope.spawn(move || attempt(|| r.head(cache)))).collect();

            // The opening is worked out while the credits are.
            let opening = (wish.intros && compare).then(|| {
                let (reels, others) = (reels.clone(), others.clone());
                scope.spawn(move || {
                    let heads: Vec<Answer<Arc<Sound>>> = heads.into_iter().map(join).collect();
                    let near: Vec<Near> = heads.iter().enumerate().skip(1).filter_map(|(k, h)| Some((k, h.clone().ok()?))).collect();
                    let sound = heads.first().and_then(|h| h.as_ref().ok());
                    let found = listened(|report| find_opening(&*reels, 0, duration, sound, &near, &others, report));
                    (heads, found)
                })
            });
            let tails: Vec<Answer<(i64, Arc<Sound>)>> = tails.into_iter().map(join).collect();
            let heard = |k: usize| tails.get(k)?.as_ref().ok().map(|(from, sound)| Heard { file: k, from: *from as f64, sound: sound.clone() });
            let credits = wish.credits.then(|| {
                listened(|report| {
                    if !wish.refine {
                        return find_credits(&*reels, 0, duration);
                    }
                    let (me, near): (_, Vec<Heard>) = (heard(0), others.iter().filter_map(|&k| heard(k)).collect());
                    let runs = me.as_ref().map_or_else(Vec::new, |me| {
                        let shared = tail_runs(&me.sound, &near.iter().map(|h| h.sound.clone()).collect::<Vec<_>>());
                        shared.into_iter().map(|r| Music { from: me.from + r.from, to: me.from + r.to, share: r.share }).collect()
                    });
                    refined_credits(&*reels, 0, duration, Ends { runs: &runs, me: me.as_ref(), near: &near }, &others, report)
                })
            });
            let opening = opening.map(join);

            // The notes come in the same order however fast the threads were.
            let (heads, opening) = opening.map_or((Vec::new(), None), |(heads, found)| (heads, Some(found)));
            let mut k = 0;
            for (file, reel) in places.near.iter().zip(&opened) {
                let label = format!("{}: ", name(file));
                if notes.take(&label, reel.as_ref().map_err(Fault::clone), compared).is_some() {
                    k += 1;
                    heads.get(k).map(|h| notes.take(&label, h.as_ref().map_err(Fault::clone), INTRO));
                    tails.get(k).map(|t| notes.take(&label, t.as_ref().map_err(Fault::clone), CREDITS));
                }
            }
            heads.first().map(|h| notes.take("", h.as_ref().map_err(Fault::clone), INTRO));
            tails.first().map(|t| notes.take("", t.as_ref().map_err(Fault::clone), CREDITS));
            let intro = opening.and_then(|(found, faults)| {
                faults.iter().for_each(|e| notes.add("", e, INTRO));
                notes.take("", found, INTRO).flatten()
            });
            let credits = credits.map_or(Ok(None), |(found, faults)| {
                faults.iter().for_each(|e| notes.add("", e, CREDITS));
                found
            });
            (intro, credits)
        });
        same()?; // also explains a failure on the way
        for place in self.shelf.faulty() {
            let label = if place.0 == path { String::new() } else { format!("{}: ", name(&place.0)) };
            notes.add(&label, &Fault::new(if bad.contains(&place) { GONE } else { UNREADABLE }), [wish.intros, wish.credits]);
        }
        let credits = match credits {
            Ok(found) => found,
            Err(e) if intro.is_none() => return Err(e.into()),
            Err(e) => {
                // An opening that was found is still worth an answer.
                notes.add("", &e, CREDITS);
                None
            }
        };
        if near < 2 && undisturbed {
            notes.shaky[0] = false; // with one neighbour there is no opening to lose
        }
        let mut answer = map([
            ("file", path.into()),
            ("duration", round3(duration).into()),
            ("neighbours", Value::Int(near as i64)),
            ("intro", intro.as_ref().map(times).into()),
            ("credits", credits.as_ref().map(times).into()),
            ("device", self.model.used_device().into()),
            ("notes", notes.all.clone().into()),
        ]);
        // Not the same as "there is none": worth another try. A damaged file keeps what was found.
        let failed = [("intro", intro.is_none() && notes.shaky[0]), ("credits", credits.is_none() && notes.shaky[1])];
        let failed: Vec<&str> = failed.into_iter().filter(|f| f.1).map(|f| f.0).collect();
        if !failed.is_empty() {
            answer.set("failed", failed.into());
        }
        // Not when a file was replaced in the meantime.
        if notes.sure
            && self.places(path, wish, &mut Vec::new()).store == places.store
            && let Err(e) = self.cache.keep_answer(&answer, &places.store, &places.older)
        {
            // A full disk or a locked folder: the answer is still good.
            notes.all.push(cut(&format!("result not remembered: {e}"), 160));
            answer.set("notes", notes.all.into());
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Places as Files;
    use std::fs;

    #[test]
    fn it_says_what_it_remembers() {
        let folder = std::env::temp_dir().join(format!("skipmark-knows-{}", std::process::id()));
        let season = folder.join("Show").join("Season 01");
        fs::create_dir_all(&season).unwrap();
        let films = [1, 2, 3].map(|n| season.join(format!("Show S01E0{n}.mkv")).to_string_lossy().into_owned());
        films.iter().for_each(|film| fs::write(film, "no film").unwrap());
        let engine = Engine::new(Cache::at(folder.join("cache")), Model::start(Files { model: PathBuf::new(), library: PathBuf::new() }));
        let both = Wish { force: false, intros: true, credits: true, refine: true, power: Power::Full };
        let opening = Wish { credits: false, ..both };
        let known = |wish| films.each_ref().map(|film| engine.knows(film, wish).0);
        let listens = |wish| films.each_ref().map(|film| engine.knows(film, wish).1 > 0);
        assert_eq!((known(both), listens(both)), ([false; 3], [true; 3]));
        let keep = |wish| engine.cache.keep_answer(&map([("duration", 1.0.into())]), &engine.places(&films[1], wish, &mut Vec::new()).store, &[]);
        keep(opening).unwrap();
        assert_eq!((known(opening), known(both)), ([false, true, false], [false; 3]));
        // The opening has to do with the beginning of the neighbours only. What was heard is not heard again.
        assert_eq!((listens(opening), listens(both)), ([true, false, true], [true; 3]));
        assert_eq!(listens(Wish { intros: false, refine: false, ..both }), [false; 3]);
        keep(both).unwrap();
        assert_eq!((known(opening), known(both), known(Wish { force: true, ..both })), ([false, true, false], [false, true, false], [false; 3]));
        // A new episode is a neighbour that was not compared.
        fs::write(season.join("Show S01E04.mkv"), "no film").unwrap();
        assert_eq!(known(both), [false; 3]);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_mistake_costs_its_own_part_only() {
        let part = |is_wrong: bool| {
            listened(|report| {
                report(Fault::new("no sound"));
                assert!(!is_wrong, "a mistake, as a test");
                Ok(5)
            })
        };
        let said = vec![Fault::new("no sound")];
        assert_eq!(part(false), (Ok(5), said.clone()));
        assert_eq!(part(true), (Err(Fault::new(MISTAKE)), said));
    }
}
