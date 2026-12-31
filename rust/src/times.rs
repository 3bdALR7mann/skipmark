//! When the pictures of a video are shown, for the parts of the file that were read already. With that it is known which pictures a
//! window is made of without another look at the file.
use crate::ffi::{CHANGE, CLEAN, Facts, NONE};
use crate::pick::Picker;
use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Included};
use std::sync::Arc;

/// One picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time {
    pub pts: i64,
    pub duration: i64,
    /// Decoding can begin here.
    pub clean: bool,
    /// The file says so, or its index leads here.
    pub key: bool,
    /// No other picture needs it: the first detector does not get such ones.
    pub lonely: bool,
}

/// What comes after a part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// Nobody has read on.
    Unknown,
    /// The part that begins with this picture.
    Part(i64),
    /// The file is over.
    End,
}

/// The pictures from one clean key picture to the next, in the order they are shown.
#[derive(Debug)]
struct Part {
    shots: Vec<Time>,
    next: Next,
}

/// The pictures that follow one jump of the reader.
#[derive(Default)]
pub struct Row(Vec<Part>);

impl Row {
    /// The next picture. Those before the first clean one do not count.
    pub fn push(&mut self, time: Time) {
        if time.clean {
            if let Some(last) = self.0.last_mut() {
                last.next = Next::Part(time.pts);
            }
            self.0.push(Part { shots: Vec::new(), next: Next::Unknown });
        }
        if let Some(last) = self.0.last_mut() {
            last.shots.push(time);
        }
    }

    /// The last picture was that of the file.
    pub fn over(&mut self) {
        if let Some(last) = self.0.last_mut() {
            last.next = Next::End;
        }
    }

    /// Takes out the parts that are complete. all: also the last one, as far as it is known.
    pub fn finished(&mut self, all: bool) -> Row {
        let last = self.0.len().saturating_sub(usize::from(!all));
        Row(self.0.drain(..last).collect())
    }
}

/// The pictures at which a Matroska file lets one begin: those its index leads to, and where that ends all it calls key pictures. Some
/// programs take others for such ones. ffmpeg begins there all the same, and what it makes of the pictures before the next key picture is
/// wrong, or nothing.
#[derive(Default)]
pub struct Cues {
    times: Arc<[i64]>,
    /// The next one. None: no picture has come yet.
    at: Option<usize>,
    /// The wrong ones since the last key picture.
    wrong: Vec<i64>,
}

impl Cues {
    /// In the order of their times.
    pub fn new(times: Arc<[i64]>) -> Cues {
        Cues { times, at: None, wrong: Vec::new() }
    }

    /// Nearly every picture is called a key picture here: nobody can begin anywhere.
    pub fn is_hopeless(&self) -> bool {
        self.wrong.len() > 8
    }

    /// The next picture in the order they are shown. For `Times::enter`: what turns out to be wrong.
    pub fn pass(&mut self, time: &Time) -> Vec<(i64, i64)> {
        let mut found = Vec::new();
        let mut at = self.at.unwrap_or_else(|| {
            // Whoever wants to begin before the first one begins there.
            found.extend(self.times.first().filter(|&&t| time.pts < t).map(|&t| (i64::MIN, t)));
            self.times.partition_point(|&t| t < time.pts)
        });
        if time.clean {
            found.extend(self.wrong.drain(..).map(|t| (t, time.pts)));
        }
        while let Some(&cue) = self.times.get(at).filter(|&&t| t <= time.pts) {
            at += 1;
            if !time.clean {
                self.wrong.push(cue);
                found.push((cue, i64::MAX));
            } else if cue < time.pts {
                found.push((cue, time.pts));
            }
        }
        if time.key && !time.clean && self.wrong.last() != Some(&time.pts) {
            self.wrong.push(time.pts);
            found.push((time.pts, i64::MAX));
        }
        self.at = Some(at);
        found
    }
}

/// Everything known of a file.
#[derive(Default)]
pub struct Times {
    /// By their first pictures.
    parts: BTreeMap<i64, Part>,
    /// Where ffmpeg may begin when it looks for the last such place before a window, and from which picture on it gets everything then.
    /// A window that begins in between lacks some. The key pictures of an MP4 file are here with the times they are decoded and shown at,
    /// a Matroska file only has those that are no key pictures. i64::MAX: nobody has read on to the next key picture.
    entries: BTreeMap<i64, i64>,
    /// The video looks different from these pictures on, or its pictures are not numbered in their order there; each with the last
    /// picture before it.
    changes: BTreeMap<i64, i64>,
}

impl Times {
    pub fn learn(&mut self, row: Row) {
        for part in row.0 {
            let better = |old: &Part| old.next == Next::Unknown && (part.next != Next::Unknown || old.shots.len() < part.shots.len());
            if self.parts.get(&part.shots[0].pts).is_none_or(better) {
                self.parts.insert(part.shots[0].pts, part);
            }
        }
    }

    /// Remembers a packet at which ffmpeg does more than to go from one picture to the next. before: the last picture that came earlier.
    pub fn note(&mut self, facts: &Facts, before: i64, mp4: bool) {
        if facts.flags & CHANGE != 0 {
            let known = self.changes.entry(facts.pts).or_insert(before);
            *known = before.min(*known);
        }
        if mp4 && facts.flags & CLEAN != 0 && facts.dts != NONE && facts.dts < facts.pts {
            self.enter(facts.dts, facts.pts);
        }
    }

    /// Whoever begins to decode at `entry` gets every picture from `shown` on.
    pub fn enter(&mut self, entry: i64, shown: i64) {
        let known = self.entries.entry(entry).or_insert(shown);
        *known = shown.min(*known);
    }

    /// Does such a place reach this window? Then it has to go the long way.
    pub fn is_unusual(&self, window: &Picker) -> bool {
        let begin = window.begin();
        let lacks = |(&entry, &shown): (&i64, &i64)| {
            begin < shown && (shown < i64::MAX || self.parts.range((Excluded(entry), Included(begin))).next().is_none())
        };
        self.entries.range(..=begin).next_back().is_some_and(lacks) || self.changes.iter().any(|(&at, &before)| window.reaches(before, at))
    }

    /// Gives the picker of a window every picture it needs. False: they are not all known.
    /// jpeg: for the first detector, which does not get the lonely ones.
    pub fn pick(&self, picker: &mut Picker, jpeg: bool) -> bool {
        let Some((_, mut part)) = self.parts.range(..=picker.begin()).next_back() else { return false };
        loop {
            let counts = |t: &&Time| !(jpeg && t.lonely);
            for time in part.shots.iter().filter(counts) {
                picker.push(time.pts);
                if picker.done {
                    return true;
                }
            }
            part = match part.next {
                Next::Unknown => return false,
                Next::Part(next) => match self.parts.get(&next) {
                    Some(next) => next,
                    None => return false,
                },
                Next::End => {
                    // Without a real length of the last picture ffmpeg guesses one: the long way does it too.
                    let Some(last) = part.shots.iter().rfind(counts).filter(|t| t.duration >= 2) else { return false };
                    picker.over(last.pts + last.duration);
                    return true;
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A film in thousandths, 24 pictures a second, with a key picture every so often; nobody needs every third picture.
    fn film(seconds: i64, keys: &[usize]) -> Vec<Time> {
        let time = |k: usize| {
            let key = keys.contains(&(k % 97)) || k == 0;
            Time { pts: 46 + k as i64 * 1001 / 24, duration: 42, clean: key, key, lonely: k % 3 == 1 }
        };
        (0..(seconds * 24) as usize).map(time).filter(|t| !(t.clean && t.lonely) || t.pts == 46).collect()
    }

    fn picker(start: i64, length: Option<i64>, fps: (i64, i64)) -> Picker {
        Picker::new(start * 1000, length.map(|l| l * 1000), 0, (1, 1000), fps, false)
    }

    /// What the reader does: all pictures, one after the other.
    fn all(film: &[Time], mut p: Picker, jpeg: bool) -> Vec<(i64, u32)> {
        let shown = || film.iter().filter(|t| !(jpeg && t.lonely));
        shown().for_each(|t| p.push(t.pts));
        let last = shown().next_back().unwrap();
        p.over(last.pts + last.duration);
        p.picked
    }

    #[test]
    fn finds_what_the_reader_finds() {
        let film = film(100, &[0, 31, 36]);
        let mut times = Times::default();
        // Read in three pieces, the second one overlapping the others, and the last one up to the end.
        for (from, to) in [(0, 700), (600, 1500), (1400, film.len())] {
            let mut row = Row::default();
            for &time in &film[from..to] {
                row.push(time);
                times.learn(row.finished(false));
            }
            if to == film.len() {
                row.over();
            }
            times.learn(row.finished(true));
        }
        for (k, fps) in [(12, 1), (5, 1), (1, 1), (1, 2)].into_iter().cycle().enumerate().take(400) {
            let (start, jpeg) = (46 + k as i64 * 211, k % 5 == 0);
            let length = (k % 7 > 0).then_some(k as i64 * 37 % 9000 + 1);
            let mut p = picker(start, length, fps);
            assert!(times.pick(&mut p, jpeg) && p.done, "{start} {length:?}");
            assert_eq!(p.picked, all(&film, picker(start, length, fps), jpeg), "{start} {length:?} {fps:?}");
        }
    }

    #[test]
    fn says_what_it_does_not_know() {
        let film = film(60, &[0, 50]);
        let mut row = Row::default();
        film[200..600].iter().for_each(|&t| row.push(t));
        let mut times = Times::default();
        times.learn(row);
        let known = |start: i64, length: i64| times.pick(&mut picker(start, Some(length), (5, 1)), false);
        let (first, last) = (film[200..].iter().find(|t| t.clean).unwrap().pts, film[599].pts);
        assert!(known(first, 1000) && known(first + 777, 3000) && known(last - 1000, 900));
        assert!(!known(first - 1, 1000), "before the first key picture");
        assert!(!known(last - 1000, 1100), "after the last picture");
        assert!(!times.pick(&mut picker(first, None, (5, 1)), false), "up to the end");
    }

    #[test]
    fn knows_where_ffmpeg_stumbles() {
        let facts = |pts, flags| Facts { pts, dts: pts - 83, flags, ..Facts::default() };
        let mut times = Times::default();
        times.note(&facts(100_000, CLEAN), 99_958, true);
        times.note(&facts(200_000, CLEAN), 199_958, false);
        times.note(&facts(300_000, CHANGE), 299_958, true);
        times.note(&facts(500_000, CHANGE), 440_000, true);
        times.note(&facts(500_000, CHANGE), 500_000, true);
        let unusual = |start, length| times.is_unusual(&picker(start, length, (5, 1)));
        for (start, answer) in [(99_916, false), (99_917, true), (99_999, true), (100_000, false), (199_950, false)] {
            assert_eq!(unusual(start, Some(1000)), answer, "{start}");
        }
        assert!(unusual(299_000, Some(1000)) && unusual(310_000, Some(1000)) && unusual(150_000, None));
        assert!(!unusual(290_000, Some(7000)) && !unusual(370_000, Some(60_000)) && !unusual(570_000, None));
        // After a hole in the film: a window that ends in it needs the first picture after it.
        assert!(unusual(439_000, Some(3000)) && unusual(450_000, Some(3000)) && !unusual(430_000, Some(7000)));
    }

    #[test]
    fn does_not_believe_every_index() {
        // Two right places, a picture between two key pictures, a time between two pictures, and a picture after the last key picture.
        let film = film(30, &[0]);
        let keys: Vec<i64> = film.iter().filter(|t| t.clean).map(|t| t.pts).collect();
        let (wrong, between, last) = (film[220].pts, film[350].pts + 5, film[650].pts);
        assert!(keys[1] < wrong && wrong < keys[2] && keys[2] < between && between < keys[3] && *keys.last().unwrap() < last);
        let mut cues = Cues::new([keys[0], keys[1], wrong, between, last].into());
        let (mut times, mut row) = (Times::default(), Row::default());
        for time in &film[90..] {
            cues.pass(time).into_iter().for_each(|(cue, shown)| times.enter(cue, shown));
            row.push(*time);
        }
        times.learn(row);
        let clean = |from: i64| film.iter().find(|t| t.clean && t.pts > from).unwrap().pts;
        let unusual = |times: &Times, at: i64| times.is_unusual(&Picker::new(at * 1000, Some(1_000_000), 0, (1, 1000), (5, 1), false));
        for place in [wrong, between] {
            assert!(!unusual(&times, place - 1) && unusual(&times, place));
            assert!(unusual(&times, clean(place) - 1) && !unusual(&times, clean(place)));
        }
        assert!(!unusual(&times, keys[1]) && !unusual(&times, keys[1] + 9) && unusual(&times, last) && unusual(&times, last + 9000));
        // The same when the file only calls them key pictures.
        let (mut cues, mut times) = (Cues::default(), Times::default());
        for time in film[90..].iter().map(|t| Time { key: t.clean || t.pts == wrong, ..*t }) {
            cues.pass(&time).into_iter().for_each(|(cue, shown)| times.enter(cue, shown));
        }
        assert!(!unusual(&times, wrong - 1) && unusual(&times, wrong) && unusual(&times, clean(wrong) - 1) && !unusual(&times, clean(wrong)));
        let mut cues = Cues::default();
        assert!(film[1..9].iter().all(|t| cues.pass(&Time { key: true, ..*t }).len() == 1) && !cues.is_hopeless());
        assert!(!cues.pass(&Time { key: true, ..film[9] }).is_empty() && cues.is_hopeless());
    }

    #[test]
    fn does_not_know_the_next_key_picture_yet() {
        let film = film(30, &[0]);
        let last = film[650].pts;
        let mut cues = Cues::new([last].into());
        let (mut times, mut row) = (Times::default(), Row::default());
        for time in &film[90..] {
            cues.pass(time).into_iter().for_each(|(cue, shown)| times.enter(cue, shown));
            row.push(*time);
        }
        times.learn(row);
        let unusual = |times: &Times, at: i64| times.is_unusual(&Picker::new(at * 1000, Some(1_000_000), 0, (1, 1000), (5, 1), false));
        // The times go on in another part that somebody else has read.
        let mut row = Row::default();
        row.push(Time { pts: 60_000, clean: true, ..film[1] });
        times.learn(row);
        assert!(unusual(&times, 59_999) && !unusual(&times, 60_000));
        // A file whose index begins too late.
        let first = Cues::new([film[50].pts].into()).pass(&film[0]);
        assert_eq!(first, [(i64::MIN, film[50].pts)]);
        assert!(Cues::new([film[0].pts].into()).pass(&film[0]).is_empty() && Cues::default().pass(&film[0]).is_empty());
    }
}
