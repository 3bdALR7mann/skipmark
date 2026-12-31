//! First-pass end-credits detector: text density per frame, following the approach Plex uses. Not affiliated with Plex.
//!
//! Frames: one every 2 s, taken from the last 10 % of the file (15 %, then 20 % if credits start at the window edge).
use crate::films::{Answer, Fault, Films};
use crate::num::{argmax, total};
use crate::picture::{Shape, Window};
use crate::pixels::entropy;

/// What is measured in one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// 0 = one colour, 1 = noise.
    pub ent: f64,
    /// Share of the picture that is not as bright as most of it.
    pub peak: f64,
    /// Cells with text.
    pub n: usize,
    /// Where the text is, 0 to 1.
    pub x: f64,
    pub y: f64,
}

/// Text cells of the picture count from this score on.
pub const SURE: f32 = 0.999;
/// Cells per side of a picture of 320 x 320.
pub const CELLS: usize = 80;

/// bgr: a colour picture. scores: the answer of the text model, CELLS x CELLS.
pub fn measure(bgr: &[u8], scores: &[f32]) -> Reading {
    let mut levels = [[0u32; 256]; 3];
    for p in bgr.as_chunks::<3>().0 {
        for (level, &v) in levels.iter_mut().zip(p) {
            level[usize::from(v)] += 1;
        }
    }
    let size = (bgr.len() / 3) as f64;
    let peak = |h: &[u32; 256]| {
        let k = argmax(h.iter().copied());
        1.0 - h[k.saturating_sub(3)..(k + 3).min(255)].iter().map(|&c| u64::from(c)).sum::<u64>() as f64 / size
    };
    let (mut n, mut x, mut y) = (0, 0, 0);
    for (k, _) in scores.iter().enumerate().filter(|s| *s.1 >= SURE) {
        n += 1;
        x += k % CELLS;
        y += k / CELLS;
    }
    let middle = |sum: usize| if n > 0 { sum as f64 / n as f64 / CELLS as f64 } else { 0.0 };
    Reading { ent: total(levels.iter().map(entropy)) / 3.0, peak: total(levels.iter().map(peak)) / 3.0, n, x: middle(x), y: middle(y) }
}

/// Places of frames that follow each other, or nearly.
type Run = Vec<usize>;

fn share(sum: f64, n: usize) -> f64 {
    if n > 0 { sum / n as f64 } else { 0.0 }
}

struct Frames<'a>(&'a [Reading]);

impl Frames<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn mean(&self, a: usize, b: usize, key: impl Fn(&Reading) -> f64) -> f64 {
        let (a, b) = (if a < self.len() { a } else { 0 }, if 0 < b && b <= self.len() { b } else { self.len() });
        let part = &self.0[a.min(b)..b];
        share(total(part.iter().map(key)), part.len())
    }

    fn ent(&self, run: &Run) -> f64 {
        share(total(run.iter().map(|&k| self.0[k].ent)), run.len())
    }

    /// Runs holding >=5 consecutive frames of motionless text over a busy picture (signs, watermarks) are dropped.
    fn moving(&self, run: &Run) -> bool {
        let (mut seen, mut streak, mut best) = (self.0[run[0]], 0, 0);
        for f in run.iter().map(|&k| self.0[k]) {
            let same = f.ent >= 0.7
                && f.n >= 1
                && f.x > 0.0
                && f.y > 0.0
                && f.n.abs_diff(seen.n) < 3
                && (f.y - seen.y).abs() <= 0.01
                && (f.x - seen.x).abs() <= 0.01;
            if same {
                streak += 1;
            } else {
                (best, seen, streak) = (streak.max(best), f, 0);
            }
        }
        best.max(streak) < 5
    }

    fn merge_close(&self, runs: Vec<Run>) -> Vec<Run> {
        join(runs, |run, next, _| {
            next.is_some_and(|next| {
                let (last, first) = (run[run.len() - 1], next[0]);
                let gap = first - last;
                self.0[last].ent - self.0[first].ent < 0.7 && (gap <= 4 || (gap == 5 && self.ent(run) < 0.6 && self.ent(next) < 0.6))
            })
        })
    }

    /// Join runs separated by <=10 s, or by a gap that still looks like credits.
    fn merge_bridged(&self, runs: Vec<Run>) -> Vec<Run> {
        join(runs, |run, next, rest| {
            let last = run[run.len() - 1];
            let s = last + 1;
            let Some(next) = next else {
                if s + 2 < self.len() && self.mean(s, self.len(), |f| f.peak) <= 0.3 {
                    rest.extend(s + 1..self.len());
                }
                return false;
            };
            if (next[0] - last) * 2000 <= 10000 {
                return true;
            }
            let e = next[0] + 1;
            let (text, ent, peak) = (self.mean(s, e, |f| f.n as f64), self.mean(s, e, |f| f.ent), self.mean(s, e, |f| f.peak));
            (ent < 0.62 && text >= 3.5) || (ent >= 0.62 && text >= 60.0) || peak <= 0.3
        })
    }

    /// Reject runs whose text sits mostly at the bottom (subtitles) or at the edges (logos).
    fn placed_like_credits(&self, run: &Run) -> bool {
        let dense: Vec<Reading> = run.iter().map(|&k| self.0[k]).filter(|f| f.n > 8).collect();
        let good = |f: &&Reading| 0.1 < f.x && f.x < 0.9 && 0.1 < f.y && f.y < 0.7 && (f.ent < 0.75 || f.y < 0.65);
        dense.is_empty() || dense.iter().filter(good).count() as f64 / dense.len() as f64 >= 0.6
    }
}

/// Puts runs together. goes_on: does the next run belong to this one? It can also give the last run more places.
fn join(runs: Vec<Run>, goes_on: impl Fn(&Run, Option<&Run>, &mut Run) -> bool) -> Vec<Run> {
    let (mut out, mut all) = (Vec::new(), Vec::new());
    for (k, run) in runs.iter().enumerate() {
        all.extend_from_slice(run);
        let mut rest = Vec::new();
        if !goes_on(run, runs.get(k + 1), &mut rest) {
            all.append(&mut rest);
            out.push(std::mem::take(&mut all));
        }
    }
    out
}

/// (first number, last number) of the credits, counted from 1, or None when the window must be widened.
pub fn segment(readings: &[Reading]) -> Option<Vec<(usize, usize)>> {
    let (frames, n) = (Frames(readings), readings.len());
    let mut runs: Vec<Run> =
        crate::num::stretches(readings.iter().map(|f| f.ent <= 0.2 || f.n > 8)).into_iter().map(|(a, b)| (a..b).collect()).collect();
    runs.retain(|r| frames.moving(r));
    let mut runs = frames.merge_close(runs);
    runs.retain(|r| r.len() > 5);
    let mut runs = frames.merge_bridged(runs);
    runs.retain(|r| r.len() > 10 || r[r.len() - 1] + 4 > n);
    runs.retain(|r| frames.placed_like_credits(r));
    let near = |k: usize| k + 1 >= runs.len() || runs[k].len() > 30 || runs[k][runs[k].len() - 1].abs_diff(runs[k + 1][0]) < 100;
    let mut out = Vec::new();
    for run in (0..runs.len()).filter(|&k| near(k)).map(|k| &runs[k]) {
        let last = run[run.len() - 1];
        let lead = run.iter().take_while(|&&k| readings[k].n >= 10 && readings[k].ent > 0.5).count();
        let first = if lead < 5 { run.get(lead).copied().unwrap_or(last) } else { run[0] };
        let start = run.iter().copied().find(|&k| k >= first && readings[k].n >= 1).unwrap_or(first);
        if start < last {
            out.push((start + 1, last + 1));
        }
    }
    let Some(first) = out.first() else { return Some(out) };
    if first.0 < 4 {
        return None;
    }
    let end = out.len() - 1;
    if n - out[end].1 < 11 {
        out[end].1 = n;
    }
    Some(out)
}

/// The credits as (start, end) in seconds.
pub fn detect(films: &dyn Films, file: usize, duration: f64) -> Answer<Vec<(f64, f64)>> {
    let whole = (duration * 1000.0).round_ties_even() as i64;
    for from in windows(whole) {
        // Whole seconds are read from, but the thousandths stay in the result.
        let readings = films.readings(file, from / 1000)?;
        if readings.is_empty() {
            return Err(Fault::new("the end of the video cannot be read, the file may be incomplete"));
        }
        let at = |k: usize| from + (k as i64 - 1) * 2000;
        if let Some(found) = segment(&readings) {
            let end = |b: usize| if b >= readings.len() { whole } else { whole.min(at(b)) };
            return Ok(found.into_iter().map(|(a, b)| (at(a) as f64 / 1000.0, end(b) as f64 / 1000.0)).collect());
        }
    }
    Ok(Vec::new())
}

/// What is looked at from this second on: a picture every two seconds up to the end.
pub fn glance(from: i64) -> Window {
    Window { start: from * 1_000_000, length: None, fps: (1, 2), shape: Shape::Jpeg }
}

/// Where the last 10, 15 and 20 % of the file begin, in thousandths, worked out in single precision as Plex does.
pub fn windows(whole: i64) -> impl Iterator<Item = i64> {
    [0.9f32, 0.85, 0.8].into_iter().map(move |fraction| (whole as f32 * fraction) as i64)
}
