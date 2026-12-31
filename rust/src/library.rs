//! The files of the library as the detectors see them. What was worked out for a file is remembered for the next episodes of its season.
use crate::cache::{Cache, Stamp, stamp};
use crate::ffi::{NONE, Trouble};
use crate::film::{Film, Press};
use crate::films::{Answer, Fault, Films, Kept};
use crate::intro::Sound;
use crate::io::{Rank, lock};
use crate::letters::stripped;
use crate::model::{Kind, Model, Pile, Shot};
use crate::picture::{Picture, Pictures, Shape, TextMap, Window};
use crate::pixels::Clip;
use crate::plex::{Reading, glance, measure};
use crate::pool;
use crate::sys::share;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// Answers that are worked out once, however many ask, at the same time or later.
struct Memo<K, V, E>(Mutex<HashMap<K, Place<V, E>>>);

type Place<V, E> = Arc<Mutex<Option<Result<V, E>>>>;

impl<K, V, E> Default for Memo<K, V, E> {
    fn default() -> Self {
        Memo(Mutex::default())
    }
}

impl<K: Eq + Hash, V: Clone, E: Clone> Memo<K, V, E> {
    fn get(&self, key: K, work: impl FnOnce() -> Result<V, E>) -> Result<V, E> {
        let place = lock(&self.0).entry(key).or_default().clone();
        lock(&place).get_or_insert_with(work).clone()
    }

    /// Forgets the failures. Until then nothing is tried again: with a damaged file that can take a quarter of an hour every time.
    fn rest(&self) {
        lock(&self.0).retain(|_, place| matches!(*lock(place), Some(Ok(_))));
    }
}

/// One file.
pub struct Reel {
    pub path: String,
    stamp: Stamp,
    /// Seconds.
    pub duration: f64,
    film: Film,
    kept: Kept,
    readings: Memo<i64, Arc<Vec<Reading>>, Unread>,
    sounds: Memo<(i64, i64), Arc<Sound>, Fault>,
}

/// The end of a longer message: that is where the reason is.
fn end_of(text: &str) -> String {
    let all: Vec<char> = stripped(text).chars().collect();
    all[all.len().saturating_sub(200)..].iter().collect()
}

impl Reel {
    fn open(path: &str, model: &Model) -> Answer<Reel> {
        let wrong = |said: &str| Fault::new(format!("cannot read duration: {}", if said.is_empty() { "ffprobe gave no answer" } else { said }));
        let before = stamp(path);
        let model = model.clone();
        let film = Film::open(Path::new(path), move |picture| model.look(picture)).map_err(|said| wrong(&end_of(&said)))?;
        let duration = film.info().duration;
        let Some(stamp) = before.filter(|_| duration != NONE) else { return Err(wrong("")) };
        let (kept, readings, sounds) = (Kept::default(), Memo::default(), Memo::default());
        Ok(Reel { path: path.to_owned(), stamp, duration: duration as f64 / 1e6, film, kept, readings, sounds })
    }

    /// The sound print of the first part, where the opening is.
    pub fn head(&self, cache: &Cache) -> Answer<Arc<Sound>> {
        self.sound(cache, 0, (self.duration * 0.4).min(1500.0) as i64, Rank::Beginning)
    }

    /// The sound print of the end, and the second at which it begins.
    pub fn tail(&self, cache: &Cache) -> Answer<(i64, Arc<Sound>)> {
        let length = (self.duration * 0.2).min(600.0);
        let from = (self.duration - length) as i64;
        Ok((from, self.sound(cache, from, (length + 5.0) as i64, Rank::End)?))
    }

    fn sound(&self, cache: &Cache, start: i64, seconds: i64, rank: Rank) -> Answer<Arc<Sound>> {
        self.sounds.get((start, seconds), || {
            if let Some(known) = cache.sound(&self.path, self.stamp, start, seconds) {
                return Ok(Sound::new(known));
            }
            let sound = self.listen(start, seconds, rank)?;
            if !self.film.is_faulty() {
                cache.keep_sound(&self.path, self.stamp, start, seconds, &sound);
            }
            Ok(Sound::new(sound))
        })
    }

    fn listen(&self, start: i64, seconds: i64, rank: Rank) -> Answer<Vec<u32>> {
        let mut twice = false;
        loop {
            let (sound, said) = self.film.sound(start, seconds, rank);
            let why = match sound {
                Ok(sound) if !sound.is_empty() => return Ok(sound),
                Ok(_) => "ffmpeg exit code 0".into(),
                Err(Trouble::NO_STREAM) => return Err(Fault { text: "no sound track".into(), silent: true }),
                Err(Trouble::LATE) => return Err(damaged(Trouble::LATE)),
                Err(e) => e.to_string(),
            };
            if twice {
                // The lines come from ffmpeg.exe, or look like it.
                let said = end_of(&if cfg!(windows) { said.replace('\n', "\r\n") } else { said });
                return Err(Fault::new(format!("no audio fingerprint: {}", if said.is_empty() { why } else { said })));
            }
            // A busy computer: once more before giving up.
            std::thread::sleep(Duration::from_secs(1));
            twice = true;
        }
    }

    /// One picture every two seconds, on the way Plex takes: as a JPEG of about 320 x 320 to the text model.
    fn read(&self, model: &Model, from: i64) -> Result<Arc<Vec<Reading>>, Unread> {
        let window = glance(from);
        let begin = || Ok(Glance { model, press: Press::new(window.fps)?, lots: VecDeque::new(), readings: Vec::new() });
        let mut all = begin();
        let watched = self.film.watch(window, |picture| match picture {
            None => all = begin(),
            Some(picture) => {
                if let Err(e) = all.as_mut().map_or(Ok(()), |glance| glance.add(picture)) {
                    all = Err(e);
                }
            }
        });
        self.film.forget(Shape::Jpeg);
        watched?;
        let mut all = all?;
        while !all.lots.is_empty() {
            all.measure()?;
        }
        Ok(Arc::new(all.readings))
    }
}

/// So many pictures of the first detector go to the text model together, and so many such lots wait for it.
const LOT: usize = 32;
const LOTS: usize = 3;

/// The pictures of the first detector, on their way through the text model. A film has some hundred of them, and a file with strange
/// times many more, so they are given up as soon as they are measured.
struct Glance<'a> {
    model: &'a Model,
    press: Press,
    /// The oldest come first.
    lots: VecDeque<(Pile, Vec<Shot>)>,
    readings: Vec<Reading>,
}

impl Glance<'_> {
    fn add(&mut self, picture: &Picture) -> Result<(), Unread> {
        let (pixels, width, height) = self.press.take(picture, None)?;
        let shot = Shot { pixels: pixels.into(), width, height };
        if self.lots.back().is_none_or(|lot| lot.1.len() == LOT) {
            if self.lots.len() == LOTS {
                self.measure()?;
            }
            self.lots.push_back((self.model.pile(Kind::Square), Vec::new()));
        }
        if let Some((pile, shots)) = self.lots.back_mut() {
            pile.add(shot.clone());
            shots.push(shot);
        }
        Ok(())
    }

    /// Finishes the oldest lot.
    fn measure(&mut self) -> Result<(), Unread> {
        if let Some((pile, shots)) = self.lots.pop_front() {
            self.readings.extend(shots.iter().zip(pile.scores()?).map(|(shot, scores)| measure(&shot.pixels, &scores)));
        }
        Ok(())
    }
}

/// Why there are no readings.
#[derive(Clone)]
enum Unread {
    /// The file has nothing there, or it is damaged.
    File,
    /// It may be better the next time.
    Now(Fault),
}

impl From<Trouble> for Unread {
    fn from(e: Trouble) -> Unread {
        if e == Trouble::LATE { Unread::Now(damaged(e)) } else { Unread::File }
    }
}

impl From<Fault> for Unread {
    fn from(e: Fault) -> Unread {
        Unread::Now(e)
    }
}

/// So many files are remembered: a season with some more around it.
const FILES: usize = 24;
/// Bytes of their pictures that are remembered.
static PICTURES: LazyLock<usize> = LazyLock::new(|| share(32, 384 << 20));

/// The files that were worked on last.
#[derive(Default)]
pub struct Shelf(Mutex<VecDeque<Arc<Reel>>>);

impl Shelf {
    /// The file at this path as it is now: remembered, or opened. model: will be asked about its pictures.
    pub fn reel(&self, path: &str, model: &Model) -> Answer<Arc<Reel>> {
        let now = stamp(path);
        let mut reels = lock(&self.0);
        if let Some(k) = reels.iter().position(|r| r.path == path)
            && let Some(reel) = reels.remove(k)
            && now == Some(reel.stamp)
        {
            reels.push_back(reel.clone());
            return Ok(reel);
        }
        drop(reels);
        let reel = Arc::new(Reel::open(path, model)?);
        lock(&self.0).push_back(reel.clone());
        Ok(reel)
    }

    /// The files of which a part could not be read, and where that was.
    pub fn faulty(&self) -> Vec<(String, u64)> {
        lock(&self.0).iter().filter_map(|r| Some((r.path.clone(), r.film.bad_place()?))).collect()
    }

    /// An answer is complete: closes the files, so that nobody is hindered to replace them, and gives back what takes much memory. True: a
    /// part of a file could not be read. It is forgotten, with everything that was worked out for it.
    pub fn rest(&self) -> bool {
        let mut reels = lock(&self.0);
        while reels.len() > FILES {
            reels.pop_front();
        }
        let before = reels.len();
        reels.retain(|reel| {
            reel.readings.rest();
            reel.sounds.rest();
            !reel.film.rest()
        });
        let is_faulty = reels.len() < before;
        pool::rest();
        // The tiny pictures first: they are asked for most, and there is room for those of a whole season.
        let mut room = *PICTURES;
        for shape in [Shape::TinyBars, Shape::Tiny, Shape::SmallBars] {
            for film in reels.iter().rev().map(|r| &r.film) {
                match room.checked_sub(film.weight(shape)) {
                    Some(left) => room = left,
                    None => film.forget(shape),
                }
            }
        }
        is_faulty
    }
}

/// The files of one analysis: the one it is about comes first.
pub struct Reels {
    pub files: Vec<Arc<Reel>>,
    pub model: Model,
}

fn damaged(e: Trouble) -> Fault {
    Fault::new(if e == Trouble::LATE { "reading the video took too long" } else { "the video cannot be read, the file may be damaged" })
}

impl Films for Reels {
    fn pictures(&self, file: usize, window: Window) -> Answer<Pictures> {
        if window.length.is_some_and(|l| l < 0) {
            return Err(damaged(Trouble(0)));
        }
        self.files[file].film.frames(window).map_err(damaged)
    }

    fn expect(&self, file: usize, windows: &[Window]) {
        self.files[file].film.expect(windows);
    }

    fn key_pictures(&self, file: usize, seconds: i64) -> Answer<(Vec<f64>, Clip)> {
        let (mut times, mut clip) = (Vec::new(), Clip::new(Shape::TinyBars.width(), Shape::TinyBars.height()));
        for (time, picture) in self.files[file].film.key_pictures(seconds).map_err(damaged)? {
            times.push(time);
            clip.data.extend_from_slice(picture.grey());
        }
        Ok((times, clip))
    }

    fn text_maps(&self, pictures: &[Arc<Picture>]) -> Answer<Vec<TextMap>> {
        let mut seen = HashSet::new();
        let (mut unknown, mut shots) = (Vec::new(), Vec::new());
        for sight in pictures.iter().filter(|p| seen.insert(Arc::as_ptr(p))).filter_map(|p| p.sight()) {
            // Another thread can learn it at any moment, and then the pixels are gone.
            if sight.map().is_none()
                && let Some(shot) = Shot::of(sight)
            {
                unknown.push(sight);
                shots.push(shot);
            }
        }
        for (sight, scores) in unknown.iter().zip(self.model.scores(Kind::Wide, shots)?) {
            sight.read(&scores);
        }
        pictures.iter().map(|p| p.sight().and_then(|s| s.map()).cloned().ok_or_else(|| damaged(Trouble(0)))).collect()
    }

    fn readings(&self, file: usize, from: i64) -> Answer<Vec<Reading>> {
        let reel = &self.files[file];
        match reel.readings.get(from, || reel.read(&self.model, from)) {
            Ok(found) => Ok(found.to_vec()),
            Err(Unread::File) => Ok(Vec::new()),
            Err(Unread::Now(e)) => Err(e),
        }
    }

    fn duration(&self, file: usize) -> Answer<f64> {
        Ok(self.files[file].duration)
    }

    fn kept(&self, file: usize) -> &Kept {
        &self.files[file].kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Places;
    use std::cell::Cell;

    #[test]
    fn what_failed_is_tried_again_after_the_rest() {
        let (memo, tries) = (Memo::<i32, i32, &str>::default(), Cell::new(0));
        let ask = |key, answer| {
            memo.get(key, || {
                tries.set(tries.get() + 1);
                answer
            })
        };
        assert_eq!([ask(1, Err("late")), ask(1, Ok(5)), ask(2, Ok(7))], [Err("late"), Err("late"), Ok(7)]);
        assert_eq!(tries.get(), 2);
        memo.rest();
        assert_eq!([ask(1, Ok(5)), ask(2, Ok(0))], [Ok(5), Ok(7)]);
        assert_eq!(tries.get(), 3);
    }

    #[test]
    fn a_file_that_went_away_is_forgotten() {
        let path = std::env::temp_dir().join(format!("skipmark-{}-forgotten.mkv", std::process::id()));
        let (elsewhere, name) = (path.with_extension("elsewhere"), path.to_string_lossy().into_owned());
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip.mkv"), &path).unwrap();
        let (shelf, model) = (Shelf::default(), Model::start(Places { model: "nothing".into(), library: "nothing".into() }));
        let window = Window { start: 2_000_000, length: Some(1_000_000), fps: (4, 1), shape: Shape::Tiny };
        let reel = shelf.reel(&name, &model).unwrap();
        assert!(shelf.faulty().is_empty() && !shelf.rest());
        assert!(Arc::ptr_eq(&reel, &shelf.reel(&name, &model).unwrap()));
        std::fs::rename(&path, &elsewhere).unwrap();
        assert!(reel.film.frames(window).map_or(true, |all| all.is_empty()));
        std::fs::rename(&elsewhere, &path).unwrap();
        assert_eq!(shelf.faulty(), [(name.clone(), 0)]);
        assert!(shelf.rest() && !shelf.rest());
        let again = shelf.reel(&name, &model).unwrap();
        assert!(!Arc::ptr_eq(&reel, &again));
        assert_eq!(again.film.frames(window).unwrap().len(), 4);
        assert!(!shelf.rest());
        std::fs::remove_file(&path).unwrap();
    }
}
