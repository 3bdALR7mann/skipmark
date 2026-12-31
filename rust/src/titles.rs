//! Short title cards: the name of the series on black between two scenes, 12 seconds or more, at another time in every episode and too
//! short (or with too little sound) for the audio comparison. Only asked when that comparison found no opening.
//!
//! The key pictures of the file show where it is dark for a while. Those places are read closely, and the one whose lettering the
//! neighbours show too, frame by frame, is the title. What only this episode has (a date, a letter, a dark scene) finds no partner.
use crate::crew;
use crate::films::{Answer, Fault, Films, Found, More, window};
use crate::io::lock;
use crate::num::{Levels, argmax, dot64, max, mean_of, median32, min, percentile, places, round3, split, spread64, std_of};
use crate::picture::Shape;
use crate::pixels::{Clip, blur, grow};
use crate::refine::{FPS as FINE, LETTERING, fade_in, large, other_card};
use crate::shared::{FLAT, FPS, alike, grab, patterns};
use std::collections::BTreeSet;
use std::sync::Arc;

const FPS_: f64 = FPS as f64;
const FINE_: f64 = FINE as f64;
/// Seconds searched at the start of the file.
pub const HEAD: i64 = 900;
/// A dark stretch that begins earlier belongs to the logos of the studio.
const LOGOS: f64 = 14.0;
/// Seconds a title may take.
const LEAST: f64 = 12.0;
const MOST: f64 = 40.0;
/// Dark places read closely in one file.
const PLACES: usize = 10;
/// Neighbours asked.
const PARTNERS: usize = 4;
/// Seconds of lettering that must be the same.
const SAME: f64 = 2.0;
/// The same in frames.
const NEED: usize = (SAME * FPS_) as usize;
/// Grey levels between the quarters of a frame with nothing but lettering on it.
const PLAIN: f64 = 3.0;
/// Brightest point a black frame may have, noise included.
const BLACK: f64 = 34.0;

/// (from, to) in seconds: at least two dark key pictures running, or one that stands for a long time.
pub fn dark_places(at: &[f64], pictures: &Clip) -> Vec<(f64, f64)> {
    let dark: Vec<bool> = pictures.frames().map(|f| Levels::of(f).percentile(90.0) < 28.0).collect();
    let (mut out, mut k) = (Vec::new(), 0);
    while k < at.len() {
        let n = k + dark[k..].iter().take_while(|&&d| d).count();
        if n > k && n < at.len() && at[k] >= LOGOS && (6.0..=MOST + 10.0).contains(&(at[n] - at[k])) {
            out.push((at[k.saturating_sub(1)], at[n]));
        }
        k = n.max(k + 1);
    }
    out.truncate(PLACES);
    out
}

/// Enough frames with lettering on a plain dark background? A little looser than what plain_around() asks for in the end, so a
/// place without them could never become a title, and the neighbours need not be read for it.
pub fn lettering_on_black(a: &Clip) -> bool {
    let shows = |f: &&[u8]| {
        let levels = Levels::of(f);
        let high = levels.percentile(75.0);
        high - levels.percentile(25.0) <= PLAIN + 2.0 && high < 32.0 && std_of(f) >= FLAT
    };
    !a.is_empty() && a.frames().filter(shows).count() as f64 >= 0.8 * SAME * FPS_
}

/// (second, small pictures) of the dark places. Remembered, because the next episodes of the season ask for the same files.
pub fn clips(films: &dyn Films, file: usize) -> Answer<Arc<Vec<(f64, Clip)>>> {
    let mut kept = lock(&films.kept(file).clips);
    if let Some(clips) = &*kept {
        return Ok(clips.clone());
    }
    let (at, pictures) = films.key_pictures(file, HEAD)?;
    let dark = dark_places(&at, &pictures);
    films.expect(file, &dark.iter().map(|&(lo, hi)| window(lo, hi - lo, (FPS as i64, 1), Shape::TinyBars)).collect::<Vec<_>>());
    let mut found = Vec::new();
    for (lo, hi) in dark {
        found.push((lo, grab(films, file, lo, hi - lo, FPS)?));
    }
    found.retain(|(_, a)| lettering_on_black(a));
    Ok(kept.insert(Arc::new(found)).clone())
}

/// (the frames in a whose lettering b shows in step with it, how many frames later b shows it), or None.
pub fn matched(a: &Clip, b: &Clip) -> Option<(Vec<usize>, i64)> {
    if a.len() < NEED || b.len() < NEED {
        return None;
    }
    let lit = |c: &Clip| -> Vec<bool> { c.frames().map(|f| std_of(f) >= FLAT).collect() };
    let (lit_a, lit_b, p, q) = (lit(a), lit(b), patterns(a), patterns(b));
    let (n, m, need) = (a.len() as i64, b.len() as i64, NEED as i64);
    let mut best: Option<(Vec<usize>, i64)> = None;
    for shift in need - n..=m - need {
        let there = |k: usize| (k as i64 + shift) as usize;
        let both: Vec<usize> = ((-shift).max(0) as usize..n.min(m - shift) as usize).filter(|&k| lit_a[k] && lit_b[there(k)]).collect();
        if both.len() < NEED {
            continue;
        }
        let hit: Vec<usize> = both.into_iter().filter(|&k| alike(&p[k], &q[there(k)], false)).collect();
        if hit.len() >= NEED && hit[hit.len() - 1] - hit[0] <= 2 * hit.len() && best.as_ref().is_none_or(|b| hit.len() > b.0.len()) {
            best = Some((hit, shift));
        }
    }
    best
}

/// Pictures per second for next_card().
const RATE: usize = 4;

/// Where next_card() looks: from, seconds.
fn after(t: f64) -> (f64, f64) {
    ((t - 0.25).max(0.0), 12.0)
}

/// Seconds after `t`, the last moment of the shared lettering, at which other lettering on black begins and stays for a second, or
/// None: the name of the episode, or a date in the story.
pub fn next_card(films: &dyn Films, file: usize, t: f64) -> Answer<Option<f64>> {
    let (from, length) = after(t);
    let fs = large(films, file, from, length, (RATE as i64, 1))?;
    let card = |f: &[u8]| {
        let levels = Levels::of(f);
        levels.from(LETTERING) >= 3
            && levels.percentile(90.0) < 28.0
            && levels.percentile(75.0) - levels.percentile(25.0) <= PLAIN
            && other_card(fs.frame(0), f)
    };
    let cards: Vec<bool> = fs.frames().map(card).collect();
    Ok(cards.windows(RATE).position(|w| !w.contains(&false)).map(|k| k as f64 / RATE as f64))
}

/// A frame without its mean, in double precision.
fn even(f: &[u8]) -> Vec<f64> {
    let mean = mean_of(f);
    f.iter().map(|&v| f64::from(v) - mean).collect()
}

fn spread(even: &[f64]) -> f64 {
    spread64(even.iter().copied()).std
}

/// Lettering stands still; a scene in the dark moves.
pub fn still(fs: &Clip, from: usize, to: usize) -> bool {
    let n = to - from;
    let (a, b) = (even(fs.frame(from + n / 3)), even(fs.frame(from + 2 * n / 3)));
    dot64(&a, &b) / a.len() as f64 >= 0.95 * (spread(&a) * spread(&b)).max(1e-6)
}

fn count(on: impl Iterator<Item = bool>) -> usize {
    on.filter(|&v| v).count()
}

/// Lettering stays in its place. It can grow letter by letter, fade, or come in with a movement and then stand, but a light or a
/// figure goes somewhere else. Nothing may move behind it: a lit window stands still too.
pub fn settled(fs: &Clip) -> bool {
    let (n, w, h) = (fs.len(), fs.width, fs.height);
    let lit: Vec<Vec<bool>> = fs
        .frames()
        .map(|f| {
            let middle = Levels::of(f).median() + 20.0;
            f.iter().map(|&v| f64::from(v) > middle).collect()
        })
        .collect();
    let lag = FINE.min(n / 2);
    let soft: Vec<Vec<f32>> = fs.frames().map(|f| blur(f, w, h, 5)).collect();
    let behind = |k: usize| {
        let both: Vec<bool> = lit[k].iter().zip(&lit[k + lag]).map(|(&a, &b)| a || b).collect();
        let change: Vec<f32> = soft[k + lag].iter().zip(&soft[k]).map(|(g, f)| g - f).collect();
        let middle = median32(&change);
        change.iter().zip(grow(&both, w, h, 4)).any(|(c, near)| !near && (c - middle).abs() > 6.0)
    };
    if count((0..n - lag).map(behind)) as f64 / (n - lag) as f64 > 0.3 {
        return false;
    }
    let sizes: Vec<usize> = lit.iter().map(|l| count(l.iter().copied())).collect();
    let common = |i: usize, j: usize| {
        let least = sizes[i].min(sizes[j]);
        (least >= 3).then(|| count(lit[i].iter().zip(&lit[j]).map(|(&a, &b)| a && b)) as f64 >= 0.8 * least as f64)
    };
    let known: Vec<bool> = (0..n - lag).filter_map(|k| common(k, k + lag)).collect();
    if known.len() >= 3 && count(known.iter().copied()) as f64 / known.len() as f64 >= 0.9 {
        return true;
    }
    // It came in with a short movement and then stands until it goes.
    let at = n * 3 / 4;
    let stands = |k: usize| common(k, at) == Some(true);
    let (mut first, mut last) = (at, at);
    while first > 0 && stands(first - 1) {
        first -= 1;
    }
    while last + 1 < n && stands(last + 1) {
        last += 1;
    }
    let place = grow(&lit[at], w, h, 2);
    // A longer movement, or one after it, can be a scene in the dark next to a caption. Then there is no marker: better none than story lost.
    let long = 1.5 * FINE_;
    first as f64 <= long
        && long <= (last - first + 1) as f64
        && lit[last + 1..].iter().all(|x| count(x.iter().zip(&place).map(|(&x, &p)| x && !p)) < 3)
}

/// What edges_of() knows of the frames around a title.
struct Title<'a> {
    fs: &'a Clip,
    plain: Vec<bool>,
    black: Vec<bool>,
}

/// A stretch of black: its first frame, the first frame that is not black any more, whether a second card stood before it.
type Black = (usize, usize, bool);

impl Title<'_> {
    /// The frames between p and q with something else on them than the lettering of frame `card`, none when it is only a moment.
    fn other(&self, p: usize, q: usize, card: usize) -> Vec<usize> {
        let a = even(self.fs.frame(card));
        let std = spread(&a);
        let differs = |&k: &usize| {
            let f = self.fs.frame(k);
            dot64(&a, &even(f)) / (a.len() as f64) < 0.5 * (std * std_of(f)).max(1e-6)
        };
        let odd: Vec<usize> = (p..q).filter(differs).collect();
        if odd.len() >= FINE / 2 { odd } else { Vec::new() }
    }

    /// The black after the lettering at `begin`. card: a frame of the lettering, else the clearest one: the first is still fading in
    /// and is like nothing. cards: a second card may stand before the black.
    fn over(&self, begin: usize, card: Option<usize>, cards: bool) -> Option<Black> {
        let n = self.fs.len();
        let k = (begin..n).find(|&k| !self.plain[k] || self.black[k]).filter(|&k| self.black[k])?;
        let odd = if k > begin {
            let clearest = || begin + argmax((begin..k).map(|j| Levels::of(self.fs.frame(j)).from(LETTERING)));
            self.other(begin, k, card.unwrap_or_else(clearest))
        } else {
            Vec::new()
        };
        if let (Some(&first), Some(&last)) = (odd.first(), odd.last())
            && !(cards && settled(&self.fs.part(first..last + 1)))
        {
            return None;
        }
        let end = (k..n).find(|&k| !self.black[k])?;
        Some((k, end, !odd.is_empty()))
    }
}

/// fs: grey frames, FINE per second. a, b: first and last frame of the shared lettering. Return (first black frame before it, first
/// frame of the story after it), or None. Only real black is followed: a night scene is nearly as dark as a title, but it has lights.
/// After the shared lettering one more card on black may follow, the name of the episode. cards: the neighbours have one there too.
/// Without that it can be a date, which is story.
pub fn edges_of(fs: &Clip, a: i64, b: i64, cards: bool) -> Option<(usize, usize)> {
    let (n, w, h) = (fs.len(), fs.width, fs.height);
    if !(0 <= a && a <= b && b < n as i64) {
        return None;
    }
    let (a, b) = (a as usize, b as usize);
    let plain: Vec<bool> = fs
        .frames()
        .map(|f| {
            let levels = Levels::of(f);
            let high = levels.percentile(75.0);
            high - levels.percentile(25.0) <= PLAIN && high < 28.0
        })
        .collect();
    if (count(plain[a..=b].iter().copied()) as f64 / (b - a + 1) as f64) < 0.9 {
        return None;
    }
    // Single bright points are noise.
    let top: Vec<f64> = fs.frames().map(|f| max(blur(f, w, h, 3).into_iter().map(f64::from))).collect();
    let low = min(top[a.saturating_sub(5 * FINE)..(b + 5 * FINE).min(n)].iter().copied());
    if low > BLACK {
        // No black near the title: its edges are unknown.
        return None;
    }
    // Bars around the picture are the edges that stay black in every frame. An edge that is dark only for a while is a door or a figure.
    let mut most = vec![false; w * h];
    for f in fs.frames() {
        most.iter_mut().zip(f).for_each(|(m, &v)| *m |= v > 4);
    }
    let rows = places(most.chunks_exact(w).map(|row| row.contains(&true)));
    let columns = places((0..w).map(|x| most.iter().skip(x).step_by(w).any(|&v| v)));
    let (&up, &down) = (rows.first()?, rows.last()?);
    let (left, right) = (columns[0], columns[columns.len() - 1]);
    let even = fs.frames().map(|f| {
        let part: Vec<u8> = f[up * w..(down + 1) * w].chunks_exact(w).flat_map(|row| &row[left..=right]).copied().collect();
        let darkest = min(blur(&part, right + 1 - left, down + 1 - up, 3).into_iter().map(f64::from));
        (Levels::of(&part).median() as f32 - darkest as f32) <= 8.0
    });
    let black = even.zip(&plain).zip(&top).map(|((even, &plain), &top)| plain && even && top <= (low + 6.0).min(BLACK)).collect();
    let title = Title { fs, plain, black };
    let (plain, black) = (&title.plain, &title.black);
    let mut start = a;
    // The lettering fades in.
    while start > 0 && plain[start - 1] && !black[start - 1] {
        start -= 1;
    }
    if start == 0 || !black[start - 1] || !title.other(start, a, a).is_empty() {
        // No black in front of it: nothing says where the story stopped.
        start = a;
    }
    let lead = start;
    while start > 0 && black[start - 1] {
        start -= 1;
    }
    let mut gap = title.over(b, Some(b), cards)?;
    if start == 0 {
        return None;
    }
    // The last lights of a scene that fades out are still story.
    let rest: Vec<f64> = (start..lead).map(|k| f64::from(Levels::of(fs.frame(k)).max())).collect();
    if !rest.is_empty() {
        let dark = percentile(&rest, 25.0) + 6.0;
        start += rest.iter().position(|&v| v <= dark).unwrap_or(0);
    }
    if cards
        && !gap.2
        && let Some(card) = title.over(gap.1, None, cards)
        && !card.2
        && (FINE..=8 * FINE).contains(&(card.0 - gap.1))
        && still(fs, gap.1, card.0)
    {
        gap = card;
    }
    Some((start, gap.1))
}

/// Where the story stops before the lettering and where it comes back, in seconds, or None.
pub fn plain_around(films: &dyn Films, file: usize, first: f64, last: f64, cards: bool) -> Answer<Option<(f64, f64)>> {
    let lo = (first - 15.0).max(0.0);
    let fs = large(films, file, lo, last + 20.0 - lo, (FINE as i64, 1))?;
    let found = edges_of(&fs, ((first - lo) * FINE_) as i64, ((last - lo) * FINE_) as i64, cards);
    Ok(found.map(|(a, b)| (lo + a as f64 / FINE_, lo + b as f64 / FINE_)))
}

/// per_partner: for every neighbour the frames whose lettering it shares. (votes, first, last), most votes first, then the longest:
/// stretches in which at least two neighbours share the very same frames, not a card here and another card there.
pub fn together(per_partner: &[BTreeSet<usize>]) -> Vec<(usize, usize, usize)> {
    let every: BTreeSet<usize> = per_partner.iter().flatten().copied().collect();
    let joint: Vec<usize> = every.into_iter().filter(|k| count(per_partner.iter().map(|m| m.contains(k))) >= 2).collect();
    let mut out = Vec::new();
    for part in split(&joint, 3 * FPS).filter(|part| part.len() >= NEED) {
        let votes = count(per_partner.iter().map(|m| count(part.iter().map(|k| m.contains(k))) >= NEED));
        if votes >= 2 {
            out.push((votes, part[0], part[part.len() - 1]));
        }
    }
    out.sort_by_key(|&(votes, first, last)| (std::cmp::Reverse(votes), std::cmp::Reverse(last - first)));
    out
}

/// A neighbour that shows the same lettering: its number, and how many seconds later it stands there.
type Partner = (usize, f64);

/// report: called with the error of a neighbour that cannot be read.
pub fn find_title(films: &dyn Films, file: usize, near: &[usize], report: &mut dyn FnMut(Fault)) -> Answer<Option<Found>> {
    let near = &near[..near.len().min(PARTNERS)];
    if near.len() < 2 {
        return Ok(None);
    }
    let mine = clips(films, file)?;
    if mine.is_empty() {
        return Ok(None);
    }
    let read: Vec<Answer<_>> = crew::scope(|scope| {
        let all: Vec<_> = near.iter().map(|&f| scope.spawn(move || clips(films, f))).collect();
        all.into_iter().map(|one| one.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    let mut others = Vec::new();
    for one in read {
        others.push(one.unwrap_or_else(|e| {
            // A neighbour that cannot be read has no vote.
            report(e);
            Arc::default()
        }));
    }
    let mut found: Vec<(usize, f64, f64, Vec<Partner>)> = Vec::new();
    for (lo, a) in mine.iter() {
        // For every neighbour: the frames it shares, and how many seconds later they stand there.
        let hits: Vec<Vec<(Vec<usize>, f64)>> = others
            .iter()
            .map(|o| o.iter().filter_map(|(there, b)| matched(a, b).map(|(hit, shift)| (hit, there - lo + shift as f64 / FPS_))).collect())
            .collect();
        let masks: Vec<BTreeSet<usize>> = hits.iter().map(|o| o.iter().flat_map(|h| &h.0).copied().collect()).collect();
        for (votes, first, last) in together(&masks) {
            let mut partners = Vec::new();
            for (&f, o) in near.iter().zip(&hits) {
                let within = |h: &[usize]| h.iter().filter(|&&k| first <= k && k <= last).count();
                let best = o.iter().map(|(h, later)| (within(h), *later)).max_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                partners.extend(best.filter(|b| b.0 >= NEED).map(|(_, later)| (f, later)));
            }
            found.push((votes, lo + first as f64 / FPS_, lo + last as f64 / FPS_, partners));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then((a.1 - a.2).total_cmp(&(b.1 - b.2))));
    for (votes, first, last, partners) in found.into_iter().take(PLACES) {
        let own = next_card(films, file, last)?;
        let mut follow = 0;
        if let Some(own) = own {
            for &(f, later) in &partners {
                let (from, length) = after(last + later);
                films.expect(f, &[window(from, length, (RATE as i64, 1), Shape::SmallBars)]);
            }
            for (f, later) in partners {
                match next_card(films, f, last + later) {
                    Ok(theirs) => follow += usize::from(theirs.is_some_and(|t| (t - own).abs() <= 3.0)),
                    Err(e) => report(e),
                }
            }
        }
        let cards = follow >= 2;
        let Some((start, end)) = plain_around(films, file, first, last, cards)? else { continue };
        let end = fade_in(films, file, end)?;
        if !(LEAST..=MOST).contains(&(end - start)) {
            continue;
        }
        // The end in front of the name of the episode.
        let title = if cards { plain_around(films, file, first, last, false)? } else { None };
        let stop = title.map(|t| t.1).filter(|&stop| stop < end - 1.0 && stop - start >= LEAST);
        return Ok(Some(Found {
            start: round3(start),
            end: round3(stop.unwrap_or(end)),
            confidence: "medium",
            method: format!("title card {votes}/{}{}", near.len(), if stop.is_some() { "+card" } else { "" }),
            more: if stop.is_some() { More::CardEnd(round3(end)) } else { More::Nothing },
        }));
    }
    Ok(None)
}
