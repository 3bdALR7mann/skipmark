//! Closing montage: a row of still pictures after the story, before the preview of the next episode. Common in Korean series.
//!
//! The names over it are too small for the text model and the pictures are other ones in every episode, so neither text nor the shared
//! picture finds it. What it always has is its form: pictures of a few seconds each, one after the other, either completely still
//! ("frozen") or melting into each other ("dissolve"). A story can have such a row too, so it only counts near the end of the file and
//! when the neighbours have one of the same kind there.
use crate::films::{Answer, Fault, Films, window};
use crate::io::lock;
use crate::num::{Levels, Soft, argmax, dot32, max, mean32, median, percentile, percentile32, spread32, spread64};
use crate::picture::{Shape, Window};
use crate::pixels::{Clip, box_sums};
use crate::refine::inside;
use crate::shared::grab;
use std::sync::Arc;

pub const FPS: usize = 10;
const FPS_: f64 = FPS as f64;
/// Seconds read at the end of the file.
const WINDOW: f64 = 220.0;
/// The row must end this close to the end of the file.
const REACH: f64 = 160.0;
/// Frames one picture stays.
const STAYS: std::ops::RangeInclusive<usize> = 14..=48;
/// Frames the time between two soft changes may vary (standard deviation).
const UNEVEN: f64 = 5.0;
/// Change within 0.4 s that a picture between two soft changes may show.
const MOVES: f64 = 0.05;
/// More change than this within 0.4 s: a shot of the story. First pictures of real rows stay below 0.05.
const MOVING: f64 = 0.06;
/// Frames running with that much change.
const BURST: usize = 6;
/// Frames a still first picture may stay longer or shorter than the ones after it.
const PACE: f64 = 5.0;
/// Seconds the first picture may be longer or shorter than in a neighbour.
const AS_LONG: f64 = 0.65;
/// Neighbours asked.
const PARTNERS: usize = 4;
/// Frames of black in front of the first picture that count as part of the row. Real series have up to 1.3 s; more could be a last
/// shot in the dark, which no brightness tells from black for sure.
const GAP: usize = 15;

/// Per frame: black, at any level and with some noise. A scene in the dark has parts that are brighter or darker than the rest.
pub fn black_frames(a: &Clip) -> Vec<bool> {
    let black = |f: &[u8]| {
        let (part, width, height) = inside(f, a.width, a.height);
        let soft = Soft::of(&box_sums(&part, width, height, 3));
        let (bottom, middle, top) = (soft.percentile(2.0), soft.percentile(50.0), soft.percentile(98.0));
        top < 28.0 && top - middle <= 6.0 && middle - bottom <= 6.0 && soft.max() - middle <= 12.0 && middle - soft.min() <= 8.0
    };
    a.frames().map(black).collect()
}

/// Frames without their mean and all of the same spread, so that only the pattern counts.
struct Even {
    size: usize,
    x: Vec<f32>,
    spread: Vec<f32>,
}

impl Even {
    fn of(a: &Clip) -> Even {
        let (mut x, mut spread) = (Vec::with_capacity(a.data.len()), Vec::with_capacity(a.len()));
        for f in a.frames() {
            let rest = spread32(&f.iter().map(|&v| f32::from(v)).collect::<Vec<_>>()).rest;
            let std = spread32(&rest).std;
            x.extend(rest.iter().map(|v| v / std.max(1.0)));
            spread.push(std);
        }
        Even { size: a.size(), x, spread }
    }

    fn len(&self) -> usize {
        self.spread.len()
    }

    fn row(&self, k: usize) -> &[f32] {
        &self.x[k * self.size..(k + 1) * self.size]
    }

    /// 1 = the same picture.
    fn same(&self, i: usize, j: usize) -> f32 {
        dot32(self.row(i), self.row(j)) / self.size as f32
    }

    /// How different the frames `lag` apart are, 0 = the same picture, centred between them.
    fn unlike(&self, lag: usize) -> Vec<f64> {
        let mut d = vec![0.0; self.len()];
        for k in lag..self.len() {
            d[lag / 2 + k - lag] = f64::from(1.0 - self.same(k, k - lag));
        }
        d
    }

    /// How different every frame is from the one before.
    fn steps(&self, equal: impl Fn(usize) -> bool) -> Vec<f64> {
        (0..self.len()).map(|k| if k == 0 || equal(k) { 0.0 } else { f64::from(1.0 - self.same(k, k - 1)) }).collect()
    }
}

/// Is this the largest number of all that are at most `by` places away?
fn peak(a: &[f64], i: usize, by: usize) -> bool {
    a[i] == max(a[i.saturating_sub(by)..(i + by + 1).min(a.len())].iter().copied())
}

/// The places at which the picture changes at once.
fn hard_cuts(step: &[f64]) -> Vec<usize> {
    (1..step.len()).filter(|&i| step[i] >= 0.25 && peak(step, i, 3)).collect()
}

/// A part of a row; one that ends before it begins is empty.
fn part<T>(a: &[T], from: usize, to: usize) -> &[T] {
    let to = to.min(a.len());
    &a[from.min(to)..to]
}

/// Five or more pictures in a row that do not move at all. A quiet last shot of the story can be as still as they are, but the
/// pictures keep a pace and it does not: a first one of another length is left out.
fn frozen_rows(near: &[f64], spread: &[f32]) -> Vec<(usize, usize)> {
    let all: Vec<usize> = (4..near.len().saturating_sub(4)).filter(|&i| near[i] >= 0.08 && peak(near, i, 4)).collect();
    let edge: Vec<usize> = (0..all.len()).filter(|&k| k == 0 || all[k] - all[k - 1] > 4).map(|k| all[k]).collect();
    let quiet = |w: &[usize]| {
        let (p, q) = (w[0], w[1]);
        let inner = part(near, p + 4, q - 3);
        STAYS.contains(&(q - p)) && inner.len() > 3 && percentile(inner, 80.0) <= 0.006 && mean32(&spread[p + 4..q - 3]) >= 8.0
    };
    let still: Vec<bool> = edge.windows(2).map(quiet).collect();
    let (mut out, mut k) = (Vec::new(), 0);
    while k < still.len() {
        let n = k + still[k..].iter().take_while(|&&s| s).count();
        if n - k >= 5 {
            let mut first = k;
            let off = |first: usize| {
                let pace: Vec<f64> = edge[first + 1..=n].windows(2).map(|w| (w[1] - w[0]) as f64).collect();
                ((edge[first + 1] - edge[first]) as f64 - median(&pace)).abs() > PACE
            };
            while n - first >= 4 && off(first) {
                first += 1;
            }
            if n - first >= 4 {
                out.push((edge[first], edge[n]));
            }
        }
        k = n.max(k + 1);
    }
    out
}

/// Does somebody move in this shot, all the time or for more than half a second? He can walk in and then stand still. A closing
/// picture can open with a flash or shake a little, but in real rows never for more than 4 frames running.
fn story_shot(moved: &[f64]) -> bool {
    let (mut run, mut longest) = (0, 0);
    for &v in moved {
        run = if v > MOVING { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    !moved.is_empty() && (median(moved) > MOVING || longest >= BURST)
}

/// Five or more soft changes in a row without a hard cut between them, at an even pace and with pictures that hardly move.
/// Soft shots inside a story come at any pace, and people and camera move in them.
fn dissolve_rows(x: &Even, near: &[f64]) -> Vec<Vec<usize>> {
    let (step, wide) = (x.steps(|_| false), x.unlike(12));
    let hard = hard_cuts(&step);
    let mut soft: Vec<usize> = Vec::new();
    for i in 10..x.len().saturating_sub(10) {
        // Much changes over a second, but no single frame carries it.
        let gentle = || max(step[i - 7..i + 8].iter().copied()) <= 0.45 * wide[i];
        if wide[i] >= 0.2 && peak(&wide, i, 8) && gentle() && soft.last().is_none_or(|&s| i - s > 8) {
            soft.push(i);
        }
    }
    let goes_on = |a: &usize, b: &usize| STAYS.contains(&(b - a)) && !hard.iter().any(|h| a < h && h < b);
    let mut out = Vec::new();
    for mut run in soft.chunk_by(goes_on) {
        // Soft shots of the story in front of the row.
        while run.len() > 1 && story_shot(part(near, run[0] + 6, run[1] - 5)) {
            run = &run[1..];
        }
        if run.len() < 5 {
            continue;
        }
        let pace = spread64(run.windows(2).map(|w| (w[1] - w[0]) as f64)).std;
        let moves: Vec<f64> = run.windows(2).map(|w| median(part(near, w[0] + 6, w[1] - 5))).collect();
        if pace <= UNEVEN && median(&moves) <= MOVES {
            out.push(run.to_vec());
        }
    }
    out
}

/// Does a picture begin here with a hard cut or after black? The first picture of every real row does. Somebody who walks through a
/// shot changes the picture as much, but little by little.
fn opens_at_once(x: &Even, dark: &[bool], at: usize) -> bool {
    if part(dark, at.saturating_sub(16), at + 5).contains(&true) {
        return true;
    }
    let (lo, hi) = (at.saturating_sub(5).max(1), (x.len() - 1).min(at + 6));
    if hi <= lo {
        return false;
    }
    let step: Vec<f32> = (lo..hi).map(|k| 1.0 - x.same(k, k - 1)).collect();
    let place = argmax(step.iter().copied());
    let (k, most) = (lo + place, step[place]);
    let whole = 1.0 - f64::from(x.same(k.saturating_sub(4), (x.len() - 1).min(k + 4)));
    most >= 0.28 && most >= (0.6 * whole) as f32
}

/// The first frame from `at` on, before `end`, with nothing dark in it and the two after it.
fn clear(dark: &[bool], at: usize, end: usize) -> Option<usize> {
    (at..end).find(|&i| !part(dark, i, i + 3).contains(&true))
}

/// The row is noticed at its first soft change. Its first picture opened with the last clear change 1 to 7 seconds before that,
/// and the black gap in front of it belongs to it. A change inside a dark shot is not that place: go on to where the picture comes.
fn first_picture(x: &Even, near: &[f64], dark: &[bool], p: usize) -> usize {
    let last = (p.saturating_sub(70).max(5)..p.saturating_sub(9)).rfind(|&i| near[i] >= 0.3 && peak(near, i, 4));
    let mut at = last.unwrap_or(p);
    if last.is_some() && !opens_at_once(x, dark, at) {
        // Movement inside a shot of the story.
        return p;
    }
    if dark[p.min(at + 4)] {
        at = clear(dark, at, p).unwrap_or(p);
    }
    let there = clear(dark, at, p).unwrap_or(at);
    let inner = part(near, there + 6, p - 5);
    if inner.len() >= 3 && story_shot(inner) {
        // That is the last shot of the story, and it melts into the first picture.
        return p;
    }
    let Some(mut k) = (at.saturating_sub(16) + 1..=at).rfind(|&i| dark[i]) else { return at };
    let after = (x.len() - 1).min(at + 4);
    if (k + 1..at.saturating_sub(2)).any(|i| x.same(i, after) < 0.3) {
        // Another picture stands between the black and the row.
        return at;
    }
    while k > 0 && dark[k - 1] && at - k < GAP {
        k -= 1;
    }
    k
}

/// A row of pictures: where it begins and ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row<T> {
    pub from: T,
    pub to: T,
    /// Pictures that melt into each other: where the first one is there, and where it begins to melt.
    pub first: Option<(T, T)>,
}

/// Rows of both kinds, first those that do not move, then those that melt into each other.
pub type Rows<T> = [Vec<Row<T>>; 2];

/// What late_rows() remembers of a file.
pub type LateRows = Rows<f64>;

/// a: small grey pictures, FPS per second.
pub fn rows_of(a: &Clip) -> Rows<usize> {
    if a.len() < 30 {
        return [Vec::new(), Vec::new()];
    }
    let (mut x, dark) = (Even::of(a), black_frames(a));
    let near = x.unlike(4);
    let melt = |run: Vec<usize>| {
        let (p, q) = (run[0], run[run.len() - 1]);
        let at = first_picture(&x, &near, &dark, p);
        Row { from: at, to: q, first: Some((clear(&dark, at, p).unwrap_or(at), p)) }
    };
    let melting: Vec<Row<usize>> = dissolve_rows(&x, &near).into_iter().map(melt).collect();
    // Names on a plain background stand still too, but they are credits and no pictures.
    for (spread, f) in x.spread.iter_mut().zip(a.frames()) {
        let levels = Levels::of(f);
        if levels.percentile(75.0) - levels.percentile(25.0) <= 2.0 {
            *spread = 0.0;
        }
    }
    // Quiet pictures that melt into each other look frozen as well. They are judged as melting ones only, also when that refuses them.
    let frozen = frozen_rows(&near, &x.spread)
        .into_iter()
        .filter(|&(p, q)| !melting.iter().any(|m| p < m.to && m.from < q))
        .map(|(from, to)| Row { from, to, first: None })
        .collect();
    [frozen, melting]
}

/// The part near the end of the file in which rows are looked for, and the second at which it begins.
pub fn late_window(duration: f64) -> (f64, Window) {
    let lo = (duration - WINDOW).max(0.0);
    (lo, window(lo, duration - lo, (FPS as i64, 1), Shape::TinyBars))
}

/// Rows near the end of the file, in seconds. Remembered, because the next episodes of the season ask for the same files.
pub fn late_rows(films: &dyn Films, file: usize) -> Answer<Arc<LateRows>> {
    let mut kept = lock(&films.kept(file).rows);
    if let Some(rows) = &*kept {
        return Ok(rows.clone());
    }
    let duration = films.duration(file)?;
    let lo = (duration - WINDOW).max(0.0);
    let second = |k: usize| lo + k as f64 / FPS_;
    let rows = rows_of(&grab(films, file, lo, duration - lo, FPS)?).map(|rows| {
        rows.into_iter()
            .filter(|row| duration - second(row.to) <= REACH)
            .map(|row| Row { from: second(row.from), to: second(row.to), first: row.first.map(|(there, melts)| (second(there), second(melts))) })
            .collect()
    });
    Ok(kept.insert(Arc::new(rows)).clone())
}

/// Frames at which the picture changes at once. From one plain frame to the next nothing changes, whatever the numbers say.
pub fn quick_cuts(a: &Clip) -> Vec<usize> {
    cuts_of(&Even::of(a), &black_frames(a))
}

fn cuts_of(x: &Even, black: &[bool]) -> Vec<usize> {
    let flat: Vec<bool> = x.spread.iter().zip(black).map(|(&s, &b)| s < 3.0 || b).collect();
    hard_cuts(&x.steps(|k| flat[k] && flat[k - 1]))
}

/// Per frame: black bars above and below a picture.
pub fn barred(a: &Clip) -> Vec<bool> {
    let bars = |f: &[u8]| {
        let lit: Vec<bool> = f.chunks_exact(a.width).map(|row| Levels::of(row).percentile(90.0) >= 24.0).collect();
        !lit[0] && !lit[lit.len() - 1] && lit[6..lit.len() - 6].contains(&true)
    };
    a.frames().map(bars).collect()
}

fn share(on: &[bool]) -> f64 {
    on.iter().filter(|&&v| v).count() as f64 / on.len() as f64
}

/// The last episode can show pictures of the crew before the names. Return the second at which they begin, or None.
/// A fast scene has quick cuts too, so two things are needed: far more of them than a scene has, and another shape of the
/// picture, bars in the story and none in these.
pub fn behind_the_scenes(films: &dyn Films, file: usize, start: f64) -> Answer<Option<f64>> {
    let a = grab(films, file, (start - 20.0).max(0.0), start.min(20.0), FPS)?;
    if a.len() < 15 * FPS || quick_cuts(&a).len() < 12 || share(&barred(&a)) > 0.1 {
        return Ok(None);
    }
    let lo = (start - WINDOW).max(0.0);
    // No bars in the story either: spares the long reading.
    if !barred(&grab(films, file, lo, 20.0, 1)?).contains(&true) {
        return Ok(None);
    }
    let a = grab(films, file, lo, start - lo, FPS)?;
    let (cuts, bars) = (quick_cuts(&a), barred(&a));
    let Some(&last) = cuts.last() else { return Ok(None) };
    if a.len() - last > 10 * FPS {
        return Ok(None);
    }
    let mut k = cuts.len() - 1;
    while k > 0 && cuts[k] - cuts[k - 1] <= 3 * FPS {
        k -= 1;
    }
    // The quick cuts can touch the last scene: the change of shape is the exact place.
    let turns =
        |&&c: &&usize| share(&bars[c.saturating_sub(2 * FPS)..c]) >= 0.9 && share(part(&bars, c, c + 2 * FPS)) <= 0.1 && share(&bars[c..]) <= 0.1;
    let Some(&at) = cuts[k..].iter().find(turns) else { return Ok(None) };
    let quick = cuts.iter().filter(|&&c| c >= at).count();
    Ok((quick >= 40 && a.len() - at >= 40 * FPS && share(&bars[..at]) >= 0.8).then(|| lo + at as f64 / FPS_))
}

/// Is there story between the last change of the row and the names? The last picture of the row may stand there, black, or a plain
/// card. Anything that moves, or another picture after a cut, may be a last shot of the story.
pub fn scene_between(films: &dyn Films, file: usize, a: f64, b: f64) -> Answer<bool> {
    let clip = grab(films, file, a, b - a, FPS)?;
    if clip.len() < FPS {
        // Nothing could be read there: unknown, so it may be story.
        return Ok(b - a >= 1.0);
    }
    let (black, x) = (black_frames(&clip), Even::of(&clip));
    let quarters: Vec<f64> = clip.frames().map(Levels::of).map(|l| l.percentile(75.0) - l.percentile(25.0)).collect();
    let cuts = cuts_of(&x, &black);
    let picture = |k: usize| !black[k] && quarters[k] > 2.0;
    if cuts.iter().filter(|&&c| picture(c - 1) && picture((c + 1).min(clip.len() - 1))).count() > 2 {
        // Quick shots.
        return Ok(true);
    }
    let ends: Vec<usize> = std::iter::once(0).chain(cuts).chain([clip.len()]).collect();
    for w in ends.windows(2) {
        let (p, q) = (w[0], w[1]);
        if q - p < if p > 0 { 4 } else { 6 } || median(&quarters[p..q]) <= 2.0 || share(&black[p..q]) >= 0.8 {
            continue;
        }
        if p > 0 {
            return Ok(true);
        }
        // The picture may still be melting in.
        let changes: Vec<f32> = ((q - 5).min(8) + 4..q).map(|k| 1.0 - x.same(k, k - 4)).collect();
        if percentile32(&changes, 80.0) > 0.01 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// (start, end) of the closing montage, or None. files: the neighbours, closest first.
/// report: called with the error of a neighbour that cannot be read.
/// before: the start of the credits found so far; only a row that begins earlier is of interest.
pub fn montage(
    films: &dyn Films,
    file: usize,
    duration: f64,
    files: &[usize],
    before: Option<f64>,
    report: &mut dyn FnMut(Fault),
) -> Answer<Option<(f64, f64)>> {
    if files.len() < 2 || before.is_some_and(|b| b <= duration - WINDOW) {
        return Ok(None);
    }
    let early = |from: f64| before.is_none_or(|b| from < b - 1.0);
    let rows = late_rows(films, file)?;
    let mut mine: Vec<(usize, Row<f64>)> = (0..2).filter_map(|kind| rows[kind].iter().find(|r| early(r.from)).map(|r| (kind, *r))).collect();
    mine.sort_by(|(_, a), (_, b)| (a.from, a.to).partial_cmp(&(b.from, b.to)).unwrap_or(std::cmp::Ordering::Equal));
    for (kind, row) in mine {
        let asked = PARTNERS.min(files.len());
        let (need, mut have, mut miss, mut alike) = (asked.div_ceil(2).max(2), 0, 0, 0);
        // A last shot of the story that melts into the row looks like its first picture, and somebody who walks in it can look like a
        // soft change. No measure of the picture tells them apart for sure. But the first picture stays about as long in every episode,
        // and a last shot does not. Unless two neighbours and most of those with a row say so, nobody knows where the story ends, and
        // the credits found by their names stay as they are.
        let melts = row.first.is_some();
        let stays = row.first.map_or(0.0, |(there, melts)| melts - there);
        // Black in front of the first picture ends the story. After a mere cut that picture can still be a last shot in which nothing
        // moves, so the marker waits until it melts into the next one: some seconds of pictures stay, but no story is lost.
        let begin = row.first.filter(|(there, _)| *there <= row.from).map_or(row.from, |(_, melts)| melts);
        if !early(begin) {
            continue;
        }
        for &f in files {
            let theirs = match late_rows(films, f) {
                Ok(rows) => rows,
                Err(e) => {
                    // A neighbour that cannot be read has no vote.
                    report(e);
                    continue;
                }
            };
            let theirs = &theirs[kind];
            *(if theirs.is_empty() { &mut miss } else { &mut have }) += 1;
            let as_long = |r: &Row<f64>| r.first.is_some_and(|(there, melts)| (melts - there - stays).abs() <= AS_LONG);
            alike += usize::from(stays > 0.0 && theirs.iter().any(as_long));
            if have >= need && (!melts || (alike >= 2 && 2 * alike >= files.len())) {
                // The others cannot change it.
                return Ok(Some((begin, row.to)));
            }
            if (have < need && miss > asked - need) || (melts && alike == 0 && have + miss >= PARTNERS) {
                // Too few, or none of the closest says so: the far ones could by chance.
                break;
            }
        }
        if melts && have >= need && alike >= 2 && 2 * alike >= have {
            return Ok(Some((begin, row.to)));
        }
    }
    Ok(None)
}
