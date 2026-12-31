//! Snap an approximate boundary to the picture: a hard cut, or the edge of a black gap.
//!
//! Audio matching is good to a second or two; the eye notices the cut. Reads a few seconds of video around the boundary.
use crate::films::{Answer, Films, Pair, Rate, clip, window};
use crate::num::{Levels, argmax, max, median, median32, min, places, split, spread32, stretches};
use crate::picture::Shape;
use crate::pixels::{Clip, blur, grow};

pub const FPS: usize = 12;
const RATE: Rate = (FPS as i64, 1);
const FPS_: f64 = FPS as f64;
/// A first scene can fade in from black for many seconds: never skip more empty black than this.
const LONG_BLACK: usize = 4 * FPS;
/// Brightest point of a frame with a title on it, however small; black and faint stars stay below.
pub const LETTERING: u8 = 48;

pub fn frames(films: &dyn Films, file: usize, start: f64, length: f64) -> Answer<Clip> {
    clip(films, file, start, length, RATE, Shape::Tiny)
}

/// Large enough for small lettering.
pub fn large(films: &dyn Films, file: usize, start: f64, length: f64, rate: Rate) -> Answer<Clip> {
    clip(films, file, start, length, rate, Shape::SmallBars)
}

/// What a frame of 160 x 90 shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Nothing as bright as a title.
    Dark = 0,
    /// Lettering on black.
    Lettering = 1,
    Picture = 2,
}

pub fn written(levels: &Levels) -> Kind {
    if levels.from(LETTERING) < 3 {
        Kind::Dark
    } else if levels.percentile(90.0) < 28.0 {
        Kind::Lettering
    } else {
        Kind::Picture
    }
}

/// The same for a frame that was made single precision before.
fn written32(levels: &Levels) -> Kind {
    if levels.from(LETTERING) < 3 {
        Kind::Dark
    } else if levels.percentile32(90.0) < 28.0 {
        Kind::Lettering
    } else {
        Kind::Picture
    }
}

/// What every frame shows. Read larger than the rest: small credits on black vanish at 64 x 36.
pub fn lettered(films: &dyn Films, file: usize, start: f64, length: f64, rate: Rate) -> Answer<Vec<Kind>> {
    Ok(large(films, file, start, length, rate)?.frames().map(|f| written(&Levels::of(f))).collect())
}

/// Second at which a scene in the dark follows a card on black, or None. start: the last second known to belong to the card.
/// lettered() takes such a scene for lettering on black. But the black behind a card stays as it is, and behind a scene it is brighter.
pub fn dark_scene(films: &dyn Films, file: usize, start: f64, end: f64) -> Answer<Option<f64>> {
    let lo = (start - 2.0).max(0.0);
    let base: Vec<f64> = large(films, file, lo, end - lo, RATE)?.frames().map(|f| Levels::of(f).median()).collect();
    let known = ((start - lo) * FPS_) as i64 - FPS as i64 / 2;
    if known < FPS as i64 / 2 || (base.len() as i64) < known + FPS as i64 {
        return Ok(None);
    }
    let known = known as usize;
    let card = median(&base[..known]);
    if card > 8.0 {
        return Ok(None);
    }
    let up: Vec<bool> = base.iter().map(|&b| b >= card + 4.0).collect();
    Ok((known..=up.len() - FPS).find(|&k| up[k..k + FPS].iter().all(|&u| u)).map(|k| lo + k as f64 / FPS_))
}

/// `np.convolve(on, np.ones(width), "same") > 0`: everything next to a marked place is marked too.
pub fn near(on: &[bool], width: usize) -> Vec<bool> {
    let n = on.len();
    // numpy swaps the two when the row is the shorter one, and then the middle is that of the row.
    let (long, before) = if n >= width { (n, width / 2) } else { (width, width - 1 - (n - 1 - n / 2)) };
    let reach = |k: usize| (k + width).saturating_sub(before + 1);
    (0..long).map(|k| (k.saturating_sub(before)..=reach(k)).any(|i| i < n && on[i])).collect()
}

/// (last frame of the opening, first frame that must not be skipped) inside a black stretch that ends at `end`.
///
/// The name of the episode on black belongs to the opening: the neighbours show a card at the same moment. Lettering that only
/// this episode has ("July 1945") belongs to the story, and so does whatever comes well after the last such card.
pub fn after_cards(lit: &[Kind], others: &[Vec<Kind>], mut from: f64, end: usize) -> (f64, usize) {
    let hit: Vec<usize> = places(lit[..end.min(lit.len())].iter().map(|&k| k != Kind::Dark)).into_iter().filter(|&k| k as f64 > from).collect();
    let mut votes = vec![0usize; lit.len()];
    for other in others.iter().filter(|o| !o.is_empty()) {
        let card: Vec<bool> = other.iter().map(|&k| k == Kind::Lettering).collect();
        // A quarter of a second of play.
        votes.iter_mut().zip(near(&card, 2 * (FPS / 4) + 1)).for_each(|(v, c)| *v += usize::from(c));
    }
    let mut last: Option<usize> = None;
    for g in split(&hit, FPS / 3) {
        let (first, final_) = (g[0], g[g.len() - 1]);
        match last {
            // The last title fades out.
            None if final_ as f64 <= from + FPS_ / 2.0 => from = final_ as f64,
            Some(l) if (first - l) as f64 > 1.5 * FPS_ => return (l as f64, first),
            _ if g.len() >= 3 => {
                let need = (others.len() as f64 / 2.0).max(2.0);
                let good: Vec<bool> = g.iter().map(|&k| votes[k] as f64 >= need).collect();
                if (good.iter().filter(|&&v| v).count() as f64) / (good.len() as f64) < 0.5 {
                    return (last.map_or(from, |l| l as f64), first);
                }
                // A date that follows the name without a gap.
                let (hold, begin) = (FPS * 3 / 4, argmax(good.iter().copied()));
                if let Some(k) = good[begin..].windows(hold).position(|w| !w.contains(&true)) {
                    let at = g[begin + k];
                    return (at as f64, at);
                }
                last = Some(final_);
            }
            _ => {}
        }
    }
    (last.map_or(from, |l| l as f64), end)
}

/// A piece of a frame: (points, width, height).
pub type Piece = (Vec<u8>, usize, usize);

/// The frame without the black bars around the picture, or the one bar on one side of it. They only show around a picture whose own
/// black is raised: in any other frame the dark rows can be part of the scene, so it stays as it is.
pub fn inside(f: &[u8], width: usize, height: usize) -> Piece {
    let whole = || (f.to_vec(), width, height);
    let ends = |on: Vec<usize>, n: usize| if on.is_empty() { (0, n) } else { (on[0], on[on.len() - 1] + 1) };
    let (top, bottom) = ends(places(f.chunks_exact(width).map(|row| row.iter().any(|&v| v > 4))), height);
    let rows = &f[top * width..bottom * width];
    let (left, right) = ends(places((0..width).map(|x| rows.iter().skip(x).step_by(width).any(|&v| v > 4))), width);
    let (w, h) = (right - left, bottom - top);
    if ((w * h) as f64) < (width * height) as f64 / 2.0 {
        return whole();
    }
    let part: Vec<u8> = rows.chunks_exact(width).flat_map(|row| &row[left..right]).copied().collect();
    if Levels::of(&part).median() > 4.0 { (part, w, h) } else { whole() }
}

/// The brightness that two of a hundred points are above.
fn top(f: &[u8]) -> f64 {
    Levels::of(f).percentile(98.0)
}

/// Black runs as (first black, first non-black).
pub type Blacks = Vec<(usize, usize)>;

/// (cut places, black runs)
pub fn events(f: &Clip) -> (Vec<usize>, Blacks) {
    let n = f.len();
    if n == 0 {
        return (Vec::new(), Vec::new());
    }
    let change = |k: usize| {
        let sum: u64 = f.frame(k - 1).iter().zip(f.frame(k)).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
        sum as f64 / f.size() as f64
    };
    let diff: Vec<f64> = std::iter::once(0.0).chain((1..n).map(change)).collect();
    let cut = |&i: &usize| {
        let near = [&diff[i.saturating_sub(6).max(1)..i], &diff[i + 1..(i + 7).min(n)]].concat();
        diff[i] >= 6.0
            && !near.is_empty()
            && diff[i] >= 3.0 * (median(&near) + 0.5)
            && diff[i] == max(diff[i.saturating_sub(2).max(1)..(i + 3).min(n)].iter().copied())
    };
    let blacks = stretches(f.frames().map(|p| top(p) < 28.0)).into_iter().filter(|(a, b)| b - a >= 3).collect();
    ((1..n).filter(cut).collect(), blacks)
}

/// Does the picture go away at the same moment in the neighbours too? Then what this episode shows alone between `since` and that
/// moment is the card with its name, made to the length of the music. The first scene of a story does not end at the same moment in
/// several episodes. Two neighbours and two thirds of them must agree.
/// why: "black" (a black gap ends at `at`) or "cut". Of a black gap the beginning counts: the first scene can start in the dark, so
/// its end differs. pairs: the neighbours. until: the card must be gone by then, because the music is over.
pub fn same_moment(films: &dyn Films, file: usize, since: f64, at: f64, why: &str, pairs: &[Pair], until: f64) -> Answer<bool> {
    let black = why == "black";
    if pairs.len() < 2 || !(black || why == "cut") || !(1.0..=8.0).contains(&(at - since)) {
        return Ok(false);
    }
    let (goal, play) = ((at - since) * FPS_, if black { 0.35 } else { 0.2 } * FPS_);
    let length = at - since + 2.0;
    for p in pairs.iter().filter(|p| since + p.shift >= 0.0) {
        films.expect(p.file, &[window(since + p.shift, length, RATE, Shape::Tiny)]);
    }
    // (first, last) frame of every black gap or cut from a second after `since` on; nothing when several shots come before `at`.
    let look = |file: usize, shift: f64| -> Answer<Blacks> {
        if since + shift < 0.0 {
            return Ok(Vec::new());
        }
        let (cuts, mut found) = events(&frames(films, file, since + shift, length)?);
        if !black {
            let several = cuts.iter().any(|&c| 1.2 * FPS_ < c as f64 && (c as f64) < goal - FPS_ / 2.0);
            found = if several { Vec::new() } else { cuts.into_iter().map(|c| (c, c)).collect() };
        }
        found.retain(|f| f.0 >= FPS);
        Ok(found)
    };
    let mine = look(file, 0.0)?;
    let Some(&(moment, _)) = mine.iter().find(|(a, b)| *a as f64 - play <= goal && goal <= *b as f64 + play) else { return Ok(false) };
    if since + moment as f64 / FPS_ > until {
        return Ok(false);
    }
    let mut votes = 0;
    for p in pairs {
        votes += usize::from(look(p.file, p.shift)?.iter().any(|(a, _)| (*a as f64 - moment as f64).abs() <= play));
    }
    Ok(votes >= 2 && 3 * votes >= 2 * pairs.len())
}

/// A frame without its mean, and how far it spreads then.
struct Even {
    rest: Vec<f32>,
    std: f32,
}

fn even(f: &[u8]) -> Even {
    let rest = spread32(&f.iter().map(|&v| f32::from(v)).collect::<Vec<_>>()).rest;
    let std = spread32(&rest).std;
    Even { rest, std }
}

/// Is the mean product of two such frames at least `share` of what it is for equal ones?
fn like(a: &Even, b: &Even, share: f64) -> bool {
    let product = crate::num::dot32(&a.rest, &b.rest) / a.rest.len() as f32;
    product >= (share * f64::from(a.std * b.std).max(1e-6)) as f32
}

pub fn same_card(f: &[u8], g: &[u8]) -> bool {
    like(&even(f), &even(g), 0.8)
}

/// Is other lettering on the second frame?
pub fn other_card(f: &[u8], g: &[u8]) -> bool {
    !like(&even(f), &even(g), 0.5)
}

/// Is all the lettering of this frame also on the card? It can be fainter or not complete yet.
fn part_of(f: &[u8], card: &[u8]) -> bool {
    let lit = f.iter().filter(|&&v| v >= LETTERING).count();
    let on_card = f.iter().zip(card).filter(|&(&v, &c)| v >= LETTERING && f32::from(c) >= (0.7 * f64::from(LETTERING)) as f32).count();
    lit >= 3 && on_card as f64 >= 0.8 * lit as f64
}

/// `t` can lie inside a card on black, because it fades in, or because black with a few small words looks the same in every episode:
/// the second at which its lettering comes up. Anything else stays.
pub fn card_start(films: &dyn Films, file: usize, t: f64) -> Answer<f64> {
    card_start_from(films, file, t, 32.0)
}

fn card_start_from(films: &dyn Films, file: usize, t: f64, longest: f64) -> Answer<f64> {
    for (reach, rate) in [(2.0, FPS), (longest, 4)] {
        let lo = (t - reach).max(0.0);
        let rate_ = rate as f64;
        let fs = if reach > 0.0 { large(films, file, lo, t - lo + 0.3, (rate as i64, 1))? } else { Clip::new(1, 1) };
        let at = (((t - lo) * rate_).round_ties_even() as i64).min(fs.len() as i64 - 1);
        let kind = |k: i64| written32(&Levels::of(fs.frame(k as usize)));
        if at < 0 || kind(at) != Kind::Lettering {
            return Ok(t);
        }
        let mut k = at;
        while k >= 0 && kind(k) == Kind::Lettering && part_of(fs.frame(k as usize), fs.frame(at as usize)) {
            k -= 1;
        }
        if k >= 0 {
            let first = t.min(lo + (k + 1) as f64 / rate_);
            return if rate == FPS { Ok(first) } else { card_start_from(films, file, first, 0.0) };
        }
    }
    Ok(t)
}

/// A card with something to read after the titles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Card {
    /// The second at which it comes.
    pub start: f64,
    /// The second at which this episode has read it out.
    pub end: f64,
    /// The same lettering in the other episodes: one more title of the opening.
    pub shared: bool,
}

/// The titles end at `t`. When a card with lettering on black follows at once, in the neighbours too, return it, else None. The same
/// lettering in every episode is one more title of the opening; the name of the episode or a quotation is another one each time.
/// How long it stays differs with the length of the text, so the card is followed here as long as it does not change. Other lettering
/// after it (a date) is story. inside: `t` can lie inside the card.
pub fn shared_card(films: &dyn Films, file: usize, t: f64, pairs: &[Pair], inside: bool) -> Answer<Option<Card>> {
    const RATE: usize = 4;
    const FINE: usize = 3 * RATE;
    const HOLD: usize = FINE * 5 / 4;
    if pairs.len() < 2 {
        return Ok(None);
    }
    let t = if inside { card_start(films, file, t)? } else { t };
    let fs = large(films, file, t, 32.0, (RATE as i64, 1))?;
    let levels: Vec<Levels> = fs.frames().map(Levels::of).collect();
    let kinds: Vec<Kind> = levels.iter().map(written32).collect();
    let Some(first) = kinds.iter().take(2 * RATE).position(|&k| k != Kind::Dark) else { return Ok(None) };
    if first + 2 * RATE >= fs.len() || kinds[first] != Kind::Lettering {
        return Ok(None);
    }
    // A scene in the dark has a background that is not plain.
    let plain = |k: usize| levels[k].percentile32(75.0) - levels[k].percentile32(25.0) <= 3.0;
    let mut card = first + RATE;
    if !plain(card) {
        return Ok(None);
    }
    // The same lettering with more letters: a title can build up one letter after the other.
    let grown = |k: usize, card: usize| {
        let both = fs.frame(card).iter().zip(fs.frame(k)).filter(|&(&c, &v)| c >= LETTERING && v >= LETTERING).count();
        both as f64 >= 0.8 * levels[card].from(LETTERING) as f64
    };
    let lit: Vec<bool> = fs.frame(card).iter().map(|&v| v >= LETTERING).collect();
    let around = grow(&lit, fs.width, fs.height, 4);
    let still = blur(fs.frame(card), fs.width, fs.height, 5);
    let raised = levels[card].median() >= 8.0;
    // Something darker than the background passes: a scene with a light in it, not a card.
    let moves = |k: usize| {
        if !raised {
            return false;
        }
        let gone: Vec<f32> = still.iter().zip(blur(fs.frame(k), fs.width, fs.height, 5)).map(|(a, b)| a - b).collect();
        let middle = median32(&gone);
        let count = gone.iter().zip(&around).filter(|&(g, a)| !a && g - middle > 6.0).count();
        count as f64 / gone.len() as f64 > 0.01
    };
    let holds = |k: usize| k < fs.len() && kinds[k] == Kind::Lettering && plain(k);
    let mut end = first + RATE;
    // One bad reading is no end.
    while end < fs.len() && kinds[end] == Kind::Lettering && (holds(end) || holds(end + 1)) && !moves(end) {
        if !same_card(fs.frame(card), fs.frame(end)) {
            if end - first > 3 * RATE || !grown(end, card) {
                break;
            }
            card = end;
        }
        end += 1;
    }
    // It never goes, or it is only a flash.
    if end >= fs.len() || ((end - first) as f64) < 1.5 * RATE as f64 {
        return Ok(None);
    }
    // The black before the card can be a second or two longer there, or so short that only a close reading sees it. Their card must come
    // up here too: one that was already there is the longer name of their episode, and says nothing about this card.
    let there = || pairs.iter().filter(|p| t + p.shift >= 1.0);
    for p in there() {
        films.expect(p.file, &[window(t + p.shift - 1.0, 7.0, (FINE as i64, 1), Shape::SmallBars)]);
    }
    let (mut votes, mut alike) = (0, 0);
    for p in there() {
        let near = large(films, p.file, t + p.shift - 1.0, 7.0, (FINE as i64, 1))?;
        let theirs: Vec<bool> = near.frames().map(|f| written32(&Levels::of(f)) == Kind::Lettering).collect();
        let comes = |k: &usize| {
            let late = *k as f64 / 3.0 - RATE as f64 - first as f64;
            theirs[*k..k + HOLD].iter().all(|&v| v) && !theirs[k - 2..*k].contains(&true) && (-3.0..=10.0).contains(&late)
        };
        if let Some(k) = (2..(theirs.len() + 1).saturating_sub(HOLD)).find(comes) {
            votes += 1;
            alike += usize::from(same_card(fs.frame(card), near.frame(k + HOLD - 1)));
        }
    }
    if votes < 2 || 3 * votes < 2 * pairs.len() {
        return Ok(None);
    }
    let mut black = end;
    while black < fs.len() && kinds[black] == Kind::Dark && black - end < LONG_BLACK / FPS * RATE {
        black += 1;
    }
    Ok(Some(Card { start: t, end: t + black as f64 / RATE as f64, shared: 2 * alike > votes }))
}

/// Which side of the opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Start,
    End,
}

/// Where opening_edge() looks: from, seconds.
fn around(t: f64, side: Side, duration: f64) -> (f64, f64) {
    let (before, after) = if side == Side::Start { (7.0, 3.0) } else { (3.0, 16.0) };
    let lo = (t - before).max(0.0);
    (lo, duration.min(t + after) - lo)
}

/// Tells the films what opening_edge() will look at.
pub fn expect_edge(films: &dyn Films, file: usize, t: f64, side: Side, duration: f64) {
    let (lo, length) = around(t, side, duration);
    films.expect(file, &[window(lo, length, RATE, Shape::Tiny)]);
}

/// Edge of the opening. t: where the sound shared with the other episodes starts or ends. Returns (time, reason).
///
/// A black gap that touches the shared sound belongs to the opening, so the marker sits where the story stops (or comes back).
/// Without one it is the nearest hard cut. The search is short on the story side: a marker inside the story is the worse mistake.
/// exact: t comes from the shared picture and is already right to a fraction of a second.
/// pairs: the neighbours, to tell the name of the episode from lettering in the story.
pub fn opening_edge(films: &dyn Films, file: usize, t: f64, side: Side, duration: f64, exact: bool, pairs: &[Pair]) -> Answer<(f64, &'static str)> {
    let plain = if exact { "picture" } else { "audio" };
    let start = side == Side::Start;
    if start && t < 2.7 {
        return Ok((0.0, "file start"));
    }
    let (lo, length) = around(t, side, duration);
    let f = frames(films, file, lo, length)?;
    if f.len() < FPS {
        return Ok((t, plain));
    }
    let (cuts, blacks) = events(&f);
    let goal = (t - lo) * FPS_;
    let reach = match (exact, start) {
        (true, _) => -0.7..=0.7,
        (_, true) => -3.0..=2.5,
        _ => -2.5..=4.5,
    };
    let level: Vec<f64> = f.frames().map(top).collect();
    let (mut lit, mut others) = (Vec::new(), Vec::new());
    if !start && !blacks.is_empty() {
        let there = || pairs.iter().filter(|p| lo + p.shift >= 0.0);
        for p in there() {
            films.expect(p.file, &[window(lo + p.shift, length, RATE, Shape::SmallBars)]);
        }
        lit = lettered(films, file, lo, length, RATE)?;
        for p in there() {
            others.push(lettered(films, p.file, lo + p.shift, length, RATE)?);
        }
    }
    let mut near: Vec<(f64, usize)> = Vec::new();
    for (mut a, mut b) in blacks {
        // A dark scene is not black: keep only the part around the darkest frame, on the side of the story.
        let low = a + argmax(level[a..b].iter().map(|v| -v));
        if start {
            a = (a..=low).rev().find(|&i| level[i] > level[low] + 5.0).map_or(a, |i| i + 1);
        } else {
            b = (low..b).find(|&i| level[i] > level[low] + 5.0).unwrap_or(b);
        }
        let (first, last) = (a as f64, b as f64);
        let off = if first <= goal && goal <= last {
            0.0
        } else if start || goal > last {
            // End: the music may still fade out while the story is back.
            (last - goal) / FPS_
        } else {
            let off = (first - goal) / FPS_;
            let since = goal - if off < 2.0 { 0.7 } else { 2.5 } * FPS_;
            if off > 0.7 && cuts.iter().any(|&c| since <= c as f64 && (c as f64) < first - FPS_ / 2.0) {
                continue; // the opening ended with that cut, the black gap comes later in the story
            }
            off
        };
        let mut other = a;
        if !start {
            // The name of the episode on black still belongs to the opening.
            let (done, stop) = after_cards(&lit, &others, first.max(goal), b);
            other = b.min(stop).min(done as usize + LONG_BLACK);
        }
        if reach.contains(&off) && ((0 < other && other < f.len()) || (start && lo == 0.0)) {
            near.push((off.abs(), other));
        }
    }
    if let Some(best) = nearest(near) {
        return Ok((lo + best as f64 / FPS_, "black"));
    }
    let reach = match (exact, start) {
        (true, _) => -0.5..=0.5,
        (_, true) => -2.5..=1.5,
        _ => -2.2..=2.5,
    };
    let near = cuts.into_iter().filter(|&c| reach.contains(&((c as f64 - goal) / FPS_))).map(|c| ((c as f64 - goal).abs(), c)).collect();
    Ok(nearest(near).map_or((t, plain), |c| (lo + c as f64 / FPS_, "cut")))
}

/// The place with the smallest distance, the first one of several.
fn nearest(near: Vec<(f64, usize)>) -> Option<usize> {
    near.into_iter().min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))).map(|n| n.1)
}

/// A scene in the dark, not black: its brighter parts stand out from the rest. Real black is the same all over, at any level.
pub fn dim_scene<'a>(fs: impl IntoIterator<Item = &'a [u8]>) -> bool {
    let out: Vec<f64> = fs
        .into_iter()
        .map(|f| {
            let levels = Levels::of(f);
            levels.percentile(98.0) - levels.median()
        })
        .collect();
    !out.is_empty() && median(&out) > 10.0
}

/// The end of the part of a black stretch in front of the lettering that comes up in it. Small names on black are part of the stretch,
/// and they stand out like the brighter parts of a dark scene.
fn before_card(level: &[f64], a: usize, b: usize) -> usize {
    let low = a + argmax(level[a..b].iter().map(|v| -v));
    (low..b).find(|&k| level[k] > level[low] + 5.0).unwrap_or(b)
}

/// The last picture goes on fading for a moment after it counts as black: the frame at which nothing of it is left.
fn faded_out(level: &[f64], a: usize, b: usize) -> usize {
    let low = min(level[a..b].iter().copied());
    (a..b).find(|&k| level[k] <= low + 2.0).unwrap_or(a)
}

/// `t` is where a black gap ends. A first scene that comes up slowly is already there a little earlier, too dark to count: go back
/// to the last frame that is still plain. Without a plain frame close by it stays.
pub fn fade_in(films: &dyn Films, file: usize, t: f64) -> Answer<f64> {
    let lo = (t - 1.5).max(0.0);
    let fs = large(films, file, lo, t - lo, RATE)?;
    let n = fs.len();
    let uneven = |f: &[u8]| {
        let levels = Levels::of(f);
        levels.percentile(75.0) - levels.percentile(25.0) >= 2.0
    };
    let k = n - fs.frames().rev().take_while(|f| uneven(f)).count();
    Ok(if 0 < k && k < n { lo + k as f64 / FPS_ } else { t })
}

/// Returns (time, reason).
pub fn snap(films: &dyn Films, file: usize, t: f64, side: Side, duration: f64) -> Answer<(f64, &'static str)> {
    let start = side == Side::Start;
    let (before, after) = if start { (3.0, 4.0) } else { (2.5, 6.0) };
    let lo = (t - before).max(0.0);
    if start && t < 1.5 {
        return Ok((0.0, "file start"));
    }
    let f = frames(films, file, lo, duration.min(t + after) - lo)?;
    if f.len() < FPS {
        return Ok((t, "audio"));
    }
    let (cuts, blacks) = events(&f);
    let level: Vec<f64> = f.frames().map(top).collect();
    let blacks: Blacks = blacks
        .into_iter()
        .filter(|&(a, b)| !dim_scene((a..before_card(&level, a, b)).map(|k| f.frame(k))))
        .map(|(a, b)| (faded_out(&level, a, b), b))
        .collect();
    let goal = (t - lo) * FPS_;
    let mut options: Vec<(f64, usize, &str)> = Vec::new();
    for &(a, b) in &blacks {
        let i = if start { a } else { b };
        if 0 < i && i < f.len() {
            // An edge outside the clip is unknown, not a boundary.
            options.push(((i as f64 - goal).abs() * 0.6, i, "black"));
        }
    }
    for c in cuts {
        if !blacks.iter().any(|&(a, b)| a <= c + 2 && c <= b + 2) {
            options.push(((c as f64 - goal).abs(), c, "cut"));
        }
    }
    options.retain(|o| o.0 <= 3.0 * FPS_);
    let best = options.into_iter().min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)));
    Ok(best.map_or((t, "audio"), |(_, i, why)| (lo + i as f64 / FPS_, why)))
}
