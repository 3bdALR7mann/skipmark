//! Where the opening and the closing sequence begin, from the picture they share with the neighbour episodes.
//!
//! The closing sequence shows the same pictures in every episode of a season; the story never does. Two episodes are lined up by the
//! end music they share, and the first moment from which their pictures stay equal is the end of the story. This tells a real closing
//! card from a sign, a screen or a programme logo inside the last scene.
use crate::films::{Answer, Films, Pair, Rate, clip, window};
use crate::intro::{STEP, Sound, compare};
use crate::num::{Levels, Spread32, argmax, dot32, median, places, split, spread32, std_of};
use crate::picture::Shape;
use crate::pixels::Clip;
use crate::refine::{FPS as FINE, Kind, dim_scene, events, frames, lettered, near};
use std::sync::Arc;

pub const FPS: usize = 5;
const FPS_: f64 = FPS as f64;
const RATE: Rate = (FPS as i64, 1);
/// Frames of play when lining up two episodes (one audio step is 0.12 s).
const PLAY: usize = 2;
/// Unequal frames bridged inside one equal stretch.
const GAP: usize = 5;
/// Seconds the pictures must stay equal.
const HOLD: f64 = 3.0;
/// Seconds looked at before the shared music starts.
const LEAD: f64 = 15.0;
/// Seconds of picture read at most.
const LONGEST: f64 = 240.0;
/// Grey spread below which a frame is plain (black).
pub const FLAT: f64 = 4.0;
const PARTNERS: usize = 3;
/// Seconds the closing picture may be away from the shared sound.
const DRIFT: usize = 3;
/// Openings are cut faster than closing titles, so they are read more often.
const OPEN_FPS: usize = 10;

pub fn grab(films: &dyn Films, file: usize, start: f64, length: f64, fps: usize) -> Answer<Clip> {
    clip(films, file, start, length, (fps as i64, 1), Shape::TinyBars)
}

/// A frame as alike() compares it.
pub type Pattern = Spread32;

pub fn patterns(a: &Clip) -> Vec<Pattern> {
    a.frames().map(|f| spread32(&f.iter().map(|&v| f32::from(v)).collect::<Vec<_>>())).collect()
}

/// Half the size: thin moving shapes that are a fraction of a frame apart in two episodes still count as the same picture.
pub fn soft_patterns(a: &Clip) -> Vec<Pattern> {
    let half = |f: &[u8]| -> Vec<f32> {
        f.chunks_exact(2 * a.width)
            .flat_map(|two| {
                let (upper, lower) = two.split_at(a.width);
                upper.as_chunks().0.iter().zip(lower.as_chunks().0).map(|(&[a, b], &[c, d])| [a, b, c, d].map(f32::from).iter().sum::<f32>() / 4.0)
            })
            .collect()
    };
    a.frames().map(|f| spread32(&half(f))).collect()
}

/// The same picture? Uses the pattern, so two dark scenes are not equal just for being dark.
/// any_tone: a nearly perfect pattern counts at any brightness (one episode in HDR, the next one not).
pub fn alike(a: &Pattern, b: &Pattern, any_tone: bool) -> bool {
    const PLAIN: f32 = FLAT as f32;
    let near = (a.mean - b.mean).abs() <= 12.0;
    if near && a.std < PLAIN && b.std < PLAIN {
        return true;
    }
    let shapes = any_tone && a.std >= PLAIN && b.std >= PLAIN;
    if !near && !shapes {
        return false;
    }
    let same = dot32(&a.rest, &b.rest) / a.rest.len() as f32 / (a.std * b.std).max(1e-6);
    (near && same >= 0.85) || (shapes && same >= 0.97)
}

/// Index where the first equal stretch of at least HOLD seconds begins, or None. A stretch open at index 0 has no known start.
pub fn first_equal(same: &[bool], fps: usize) -> Option<usize> {
    let hit = places(same.iter().copied());
    long_parts(&hit, fps).next().map(|p| p.0).filter(|&k| k > 0)
}

/// (first, last + 1) of the equal stretches that are long enough.
fn long_parts(hit: &[usize], fps: usize) -> impl Iterator<Item = (usize, usize)> {
    split(hit, GAP * fps / FPS).filter_map(move |part| {
        let (first, last) = (part[0], part[part.len() - 1]);
        let length = (last - first + 1) as f64;
        (length >= HOLD * fps as f64 && part.len() as f64 >= 0.8 * length).then_some((first, last + 1))
    })
}

/// How many frames before the end of the clip its closing black gap begins, 0 without one.
/// The picture that follows the gap may already be in the last two frames.
/// after: the frames that follow the clip. A last shot in the dark is brighter than the black in them, and it is story.
pub fn black_before(clip: &Clip, after: &Clip) -> usize {
    let n = clip.len();
    let bright = |f: &[u8]| Levels::of(f).percentile(98.0);
    let level: Vec<f64> = clip.frames().rev().map(bright).collect();
    let Some(first) = level.iter().take(3).position(|&v| v < 28.0) else { return 0 };
    let mut low = after.frames().map(bright).fold(level[first], f64::min);
    let mut k = first;
    while k < n && level[k] < 28.0 && level[k] <= low + 5.0 {
        low = low.min(level[k]);
        k += 1;
    }
    if k > first && !dim_scene((n - k..n - first).map(|i| clip.frame(i))) { k } else { 0 }
}

/// The sound of a neighbour: its number, the second at which the fingerprint begins, the fingerprint.
#[derive(Clone, Debug)]
pub struct Heard {
    pub file: usize,
    pub from: f64,
    pub sound: Arc<Sound>,
}

/// [(pair, start of the shared music)] for the neighbours whose end audio covers `guess`.
pub fn line_up(me: &Heard, near: &[Heard], guess: f64) -> Vec<(Pair, f64)> {
    let mut out = Vec::new();
    for other in near {
        let both = compare(&me.sound, &other.sound);
        let mut best: Option<(usize, f64, f64)> = None;
        for (&(s, e), &(there, _)) in both.0.iter().zip(&both.1) {
            let (start, end) = (me.from + s as f64 * STEP, me.from + e as f64 * STEP);
            if end >= guess + 5.0 && start <= guess + 30.0 && best.is_none_or(|b| e - s > b.0) {
                best = Some((e - s, (other.from + there as f64 * STEP) - start, start));
            }
        }
        out.extend(best.map(|(_, shift, start)| (Pair { file: other.file, shift }, start)));
        if out.len() == PARTNERS {
            break;
        }
    }
    out
}

/// Seconds of play when lining up two episodes.
const WIDE: f64 = PLAY as f64 / FPS_;

/// Tells the films what equal_frames() will look at.
fn expect_equal(films: &dyn Films, file: usize, pairs: &[Pair], lo: f64, length: f64, fps: usize) {
    let rate = (fps as i64, 1);
    films.expect(file, &[window(lo, length, rate, Shape::TinyBars)]);
    for p in pairs.iter().filter(|p| lo + p.shift - WIDE >= 0.0) {
        films.expect(p.file, &[window(lo + p.shift - WIDE, length + 2.0 * WIDE, rate, Shape::TinyBars)]);
    }
}

/// For each pair: which frames from `lo` on show the same picture in both episodes. Empty for a neighbour that has too little there, so
/// the answers stay in the order of the pairs. soft: half the size, and any brightness.
pub fn equal_frames(films: &dyn Films, file: usize, pairs: &[Pair], lo: f64, length: f64, fps: usize, soft: bool) -> Answer<Vec<Vec<bool>>> {
    let play = PLAY * fps / FPS;
    expect_equal(films, file, pairs, lo, length, fps);
    let ready = if soft { soft_patterns } else { patterns };
    let mine = ready(&grab(films, file, lo, length, fps)?);
    let mut out = Vec::new();
    for p in pairs {
        if lo + p.shift - WIDE < 0.0 {
            out.push(Vec::new());
            continue;
        }
        let other = ready(&grab(films, p.file, lo + p.shift - WIDE, length + 2.0 * WIDE, fps)?);
        out.push(in_play(&mine, &other, play, fps, soft));
    }
    Ok(out)
}

/// Which frames are the same as one of the other episode's, up to `play` frames earlier or later. other[play] belongs to mine[0].
fn in_play(mine: &[Pattern], other: &[Pattern], play: usize, fps: usize, any_tone: bool) -> Vec<bool> {
    let n = mine.len().min(other.len().saturating_sub(2 * play));
    if (n as f64) < HOLD * fps as f64 {
        return Vec::new();
    }
    // The middle first: it is the most likely one, and one is enough.
    let mut order: Vec<usize> = (0..=2 * play).collect();
    order.sort_by_key(|p| p.abs_diff(play));
    (0..n).map(|k| order.iter().any(|p| alike(&mine[k], &other[k + p], any_tone))).collect()
}

/// The neighbours that share the sound around second `at`, `most` at the most. near: (file, fingerprint).
pub fn opening_pairs(a: &Arc<Sound>, near: &[(usize, Arc<Sound>)], at: f64, most: usize) -> Vec<Pair> {
    let mut out = Vec::new();
    for (file, b) in near {
        let both = compare(a, b);
        let fit = both.0.iter().zip(&both.1).filter(|((s, e), _)| *s as f64 * STEP - 4.0 <= at && at <= *e as f64 * STEP + 4.0);
        let best = fit.map(|((s, e), (there, _))| (e - s, *there as i64 - *s as i64)).max();
        out.extend(best.map(|(_, shift)| Pair { file: *file, shift: shift as f64 * STEP }));
        if out.len() == most {
            break;
        }
    }
    out
}

/// The pairs for the edges of an opening: the closest ones are enough.
pub fn closest_pairs(a: &Arc<Sound>, near: &[(usize, Arc<Sound>)], at: f64) -> Vec<Pair> {
    opening_pairs(a, near, at, PARTNERS)
}

/// The common answer, or None when fewer than two or fewer than half of the neighbours have one, or they do not agree.
pub fn agreed(votes: &[f64], asked: usize) -> Option<f64> {
    if votes.len() < 2 || 2 * votes.len() < asked {
        return None;
    }
    let at = median(votes);
    (votes.iter().filter(|&v| (v - at).abs() <= 1.0).count() >= 2).then_some(at)
}

/// Where opening_start() looks: from, to.
fn around_start(at: f64) -> (f64, f64) {
    ((at - 8.0).max(0.0), at + 10.0)
}

/// Where opening_last() looks first: from, to.
fn around_end(at: f64) -> (f64, f64) {
    ((at - 10.0).max(0.0), at + 8.0)
}

/// What same_opening() compares: from the middle this many seconds to both sides.
fn around_middle(start: f64, end: f64) -> (f64, f64) {
    ((start + end) / 2.0, (end - start).min(40.0) / 2.0)
}

/// Tells the films where the picture of an opening between these moments will be compared, all at once instead of one place after the
/// other. near: (file, fingerprint).
pub fn expect_opening(films: &dyn Films, file: usize, (start, end): (f64, f64), a: &Arc<Sound>, near: &[(usize, Arc<Sound>)]) {
    let (middle, half) = around_middle(start, end);
    expect_equal(films, file, &closest_pairs(a, near, middle), middle - half, 2.0 * half, FPS);
    for (at, (lo, hi)) in [(start, around_start(start)), (end, around_end(end))] {
        expect_equal(films, file, &closest_pairs(a, near, at), lo, hi - lo, OPEN_FPS);
    }
}

/// First second from which the picture is the same in every episode, near the start of the shared sound, or None.
/// The sound alone can begin a little inside the story (a hum, a last note) or a little after the first title.
pub fn opening_start(films: &dyn Films, file: usize, at: f64, pairs: &[Pair]) -> Answer<Option<f64>> {
    let (lo, hi) = around_start(at);
    let same = equal_frames(films, file, pairs, lo, hi - lo, OPEN_FPS, true)?;
    let firsts: Vec<f64> = same.iter().filter_map(|s| first_equal(s, OPEN_FPS)).map(|k| lo + k as f64 / OPEN_FPS as f64).collect();
    // Later: names of its own can stand there, so the sound decides.
    Ok(agreed(&firsts, pairs.len()).filter(|&found| found <= at + 4.5))
}

/// Index just after the equal stretch (at least HOLD seconds) around `near`, or None.
/// Pictures that are equal again after a scene of their own are not followed: that scene is story.
pub fn last_equal(same: &[bool], fps: usize, near: f64) -> Option<usize> {
    let hit = places(same.iter().copied());
    let mut parts: Vec<(usize, usize)> = long_parts(&hit, fps).collect();
    let close = |first: usize, to: f64| first as f64 <= to + 1.5 * fps as f64;
    // Start with the stretch that was running at `near`.
    if let Some(k) = parts.iter().rposition(|p| p.0 as f64 <= near) {
        parts.drain(..k);
    } else {
        let begins = parts.iter().copied().find(|p| close(p.0, near));
        let rest = parts.get(1..).unwrap_or(&[]).to_vec();
        parts = begins.into_iter().chain(rest).collect();
        if parts.first().is_some_and(|p| !close(p.0, near)) {
            return None;
        }
    }
    let mut end: Option<usize> = None;
    for (first, last) in parts {
        if end.is_some_and(|e| !close(first, e as f64)) {
            break;
        }
        end = Some(last);
    }
    end
}

/// Last second at which the picture is still the same in every episode, from the end of the shared sound on, or None.
/// The titles can go on long after the sound differs (a song with other words in every episode), so it reads on while they do.
pub fn opening_last(films: &dyn Films, file: usize, at: f64, pairs: &[Pair]) -> Answer<Option<f64>> {
    let ((mut lo, mut hi), mut found, mut wide) = (around_end(at), None, false);
    while hi - at <= LONGEST {
        let near = (found.unwrap_or(at) - lo) * OPEN_FPS as f64;
        let same = equal_frames(films, file, pairs, lo, hi - lo, OPEN_FPS, true)?;
        let lasts: Vec<f64> = same.iter().filter_map(|s| last_equal(s, OPEN_FPS, near)).map(|k| lo + k as f64 / OPEN_FPS as f64).collect();
        let Some(now) = agreed(&lasts, pairs.len()) else {
            if found.is_none() && !wide {
                // The music may have run on over the first scene: look further back.
                (lo, wide) = ((at - 20.0).max(0.0), true);
                continue;
            }
            break;
        };
        found = Some(now);
        if now < hi - 1.5 {
            break;
        }
        (lo, hi) = (hi - 5.0, hi + 30.0);
    }
    let Some(found) = found else { return Ok(None) };
    // Black is the same in every episode too, but it is not a title: go back to the last lettering or picture they share.
    let lo = (at.min(found) - 10.0).max(0.0);
    let there = || pairs.iter().filter(|p| lo + p.shift >= 0.0);
    for p in there() {
        films.expect(p.file, &[window(lo + p.shift, found - lo, RATE, Shape::SmallBars)]);
    }
    let mut mine = lettered(films, file, lo, found - lo, RATE)?;
    let mut votes = vec![0; mine.len()];
    for p in there() {
        let other: Vec<bool> = lettered(films, p.file, lo + p.shift, found - lo, RATE)?.iter().map(|&k| k != Kind::Dark).collect();
        if !other.is_empty() {
            votes.iter_mut().zip(near(&other, 2 * PLAY + 1)).for_each(|(v, o)| *v += i32::from(o));
        }
    }
    // Lettering on black that only this episode has ("July 1945") is story.
    let alone: Vec<bool> = mine.iter().zip(&votes).map(|(&k, &v)| k == Kind::Lettering && v < 2).collect();
    let from = ((at - lo) * FPS_) as usize;
    if let Some(k) = (from..mine.len().saturating_sub(2)).find(|&k| alone[k..k + 3].iter().all(|&a| a)) {
        mine.truncate(k);
    }
    let both = mine.iter().zip(&votes).rposition(|(&k, &v)| k != Kind::Dark && v >= 2);
    Ok(both.map(|k| found.min(lo + (k + 1) as f64 / FPS_)))
}

fn pictures_in(films: &dyn Films, file: usize, start: f64, length: f64) -> Answer<usize> {
    Ok(lettered(films, file, start, length, RATE)?.into_iter().filter(|&k| k == Kind::Picture).count())
}

/// Does this episode show pictures for a second or more between the last shared one and `end`? Then the music plays over story.
pub fn own_picture(films: &dyn Films, file: usize, start: f64, end: f64) -> Answer<bool> {
    Ok(end - start > 1.0 && pictures_in(films, file, start, end - start)? >= FPS)
}

/// No picture between the end of the music and `end`: the opening went out with the music and only black follows.
pub fn black_until(films: &dyn Films, file: usize, start: f64, end: f64) -> Answer<bool> {
    Ok(pictures_in(films, file, start + 0.3, end - start - 0.3)? <= 1)
}

/// The neighbours that show the same picture with the shared sound, or [] when this is no opening: music that returns under a
/// different scene in every episode is story. Two must agree. A season can have two versions of its opening, so when the closest
/// neighbours do not agree the others are asked too. One is enough for a version that only two episodes have, but then the picture
/// must be the same for half of the time and nearly all neighbours must share half a minute of sound.
/// asked: how many neighbours the sound was compared with.
pub fn same_opening(films: &dyn Films, file: usize, start: f64, end: f64, pairs: &[Pair], asked: usize) -> Answer<Vec<usize>> {
    let (middle, half) = around_middle(start, end);
    // equal_frames() leaves the others out.
    let pairs: Vec<Pair> = pairs.iter().copied().filter(|p| middle - half + p.shift - WIDE >= 0.0).collect();
    let (mut agree, mut best) = (Vec::new(), 0.0f64);
    // A few at a time: most openings are settled by the first ones.
    for part in pairs.chunks(PARTNERS) {
        for (p, same) in part.iter().zip(equal_frames(films, file, part, middle - half, 2.0 * half, FPS, true)?) {
            // Of what was asked for, not of the little a short file has.
            let share = count(&same) as f64 / (same.len() as f64).max(2.0 * half * FPS_);
            best = best.max(share);
            if share >= 0.25 {
                agree.push(p.file);
            }
        }
        if agree.len() >= 2 {
            return Ok(agree);
        }
    }
    let one = best >= 0.5 && end - start >= 30.0 && pairs.len() as f64 >= (0.8 * asked as f64).max(5.0);
    Ok(if one { agree } else { Vec::new() })
}

pub fn count(on: &[bool]) -> usize {
    on.iter().filter(|&&v| v).count()
}

/// What a neighbour shows there: the pair, how many frames in front, the frames.
pub type Beside = (Pair, i64, Vec<Pattern>);

/// What is read of a neighbour for side_by_side(): how many frames in front, from, seconds.
fn beside(p: &Pair, lo: f64, length: f64) -> (i64, f64, f64) {
    // Less at the start of a file.
    let pad = ((DRIFT as f64).min(lo + p.shift) * FPS_ + 1e-6) as i64;
    let front = pad as f64 / FPS_;
    (pad, lo + p.shift - front, length + front + DRIFT as f64)
}

/// Tells the films what side_by_side() will look at.
fn expect_beside(films: &dyn Films, file: usize, pairs: &[Pair], lo: f64, length: f64) {
    films.expect(file, &[window(lo, length, RATE, Shape::TinyBars)]);
    for (p, (pad, start, length)) in pairs.iter().map(|p| (p, beside(p, lo, length))) {
        if pad >= PLAY as i64 {
            films.expect(p.file, &[window(start, length, RATE, Shape::TinyBars)]);
        }
    }
}

/// (frames of this file, those of the neighbours). The neighbours are read DRIFT seconds wider on both sides, so one reading serves
/// in_step() and drifted().
fn side_by_side(films: &dyn Films, file: usize, pairs: &[Pair], lo: f64, length: f64) -> Answer<(Clip, Vec<Beside>)> {
    expect_beside(films, file, pairs, lo, length);
    let mine = grab(films, file, lo, length, FPS)?;
    let mut others = Vec::new();
    for p in pairs {
        let (pad, start, length) = beside(p, lo, length);
        let other = if pad >= PLAY as i64 { patterns(&grab(films, p.file, start, length, FPS)?) } else { Vec::new() };
        others.push((*p, pad, other));
    }
    Ok((mine, others))
}

/// Per neighbour: which frames show the same picture when the episodes are lined up by the shared sound.
pub fn in_step(mine: &[Pattern], others: &[Beside]) -> Vec<Vec<bool>> {
    let step = |(_, pad, other): &Beside| {
        let from = usize::try_from(pad - PLAY as i64).unwrap_or(0).min(other.len());
        let to = usize::try_from(pad + (mine.len() + PLAY) as i64).unwrap_or(0).clamp(from, other.len());
        in_play(mine, &other[from..to], PLAY, FPS, false)
    };
    others.iter().map(step).collect()
}

/// [((file, shift of the picture), first equal frame)] for the neighbours whose closing picture does not run in step with the
/// shared sound: the music can start a second or two earlier or later against the titles. The picture itself is lined up here, and
/// it must then stay the same for most of ten seconds, because trying many places finds a chance likeness more easily.
pub fn drifted(clip: &Clip, mine: &[Pattern], others: &[Beside]) -> Vec<(Pair, usize)> {
    const TEN: usize = 10 * FPS;
    let mut out = Vec::new();
    for (pair, pad, other) in others {
        let n = mine.len().min(other.len().saturating_sub(2 * DRIFT * FPS));
        if *pad < (DRIFT * FPS) as i64 || n < TEN {
            continue;
        }
        let rows: Vec<Vec<bool>> =
            (0..=2 * DRIFT * FPS).map(|p| mine[..n].iter().zip(&other[p..]).map(|(a, b)| alike(a, b, false)).collect()).collect();
        let p = argmax(rows.iter().map(|r| count(r)));
        let close = &rows[p.saturating_sub(1)..(p + 2).min(rows.len())];
        let same: Vec<bool> = (0..n).map(|k| close.iter().any(|r| r[k])).collect();
        let Some(k) = first_equal(&same, FPS).filter(|k| k + TEN <= n) else { continue };
        let ten = &same[k..k + TEN];
        // Plain black is alike everywhere and proves nothing.
        let seen = (k..k + TEN).filter(|&i| same[i] && std_of(clip.frame(i)) >= FLAT).count();
        if count(ten) as f64 / TEN as f64 >= 0.7 && seen >= 2 * FPS {
            out.push((Pair { file: pair.file, shift: pair.shift + p as f64 / FPS_ - DRIFT as f64 }, k));
        }
    }
    out
}

/// A title that moves fast looks different when two episodes are a fraction of a second apart, so the shared picture is noticed
/// late. Look for a hard cut in the 3 seconds before `at` that the neighbours have too, and compare what follows counted from the
/// cut itself. A cut at the same moment is not enough, a story has many: the picture after it must be the same. Else `at`.
pub fn shared_cut(films: &dyn Films, file: usize, at: f64, pairs: &[Pair]) -> Answer<f64> {
    const SOME: usize = FINE * 2 / 3;
    let fine = FINE as f64;
    let lo = (at - 3.0).max(0.0);
    let length = at - lo + 1.0;
    let there = || pairs.iter().filter(|p| lo + p.shift >= 0.0);
    for p in there() {
        films.expect(p.file, &[window(lo + p.shift, length, (FINE as i64, 1), Shape::Tiny)]);
    }
    let mine = frames(films, file, lo, length)?;
    let mut theirs = Vec::new();
    for p in there() {
        let f = frames(films, p.file, lo + p.shift, length)?;
        theirs.push((soft_patterns(&f), events(&f).0));
    }
    let soft = soft_patterns(&mine);
    let goal = ((at - lo) * fine) as usize;
    let share = |a: &[Pattern], b: &[Pattern]| {
        let n = a.len().min(b.len());
        a[..n].iter().zip(b).filter(|(x, y)| alike(x, y, false)).count() as f64 / n as f64
    };
    for c in events(&mine).0 {
        if c as f64 > (at - lo - 0.3) * fine || (c + SOME).max(goal) > mine.len() {
            continue;
        }
        // A cut to black, which is alike everywhere.
        if ((c..c + SOME).filter(|&k| std_of(mine.frame(k)) >= FLAT).count() as f64 / SOME as f64) < 0.5 {
            continue;
        }
        // And the same up to `at`: a last shot of the story may come in between.
        let rest = goal - c;
        let fits = |f: &[Pattern], k: usize| {
            k.abs_diff(c) <= FINE / 3
                && k + SOME <= f.len()
                && share(&soft[c..c + SOME], &f[k..k + SOME]) >= 0.7
                && f.len() >= k + rest
                && share(&soft[c..c + rest], &f[k..k + rest]) >= 0.6
        };
        if theirs.iter().filter(|(f, cuts)| cuts.iter().any(|&k| fits(f, k))).count() >= 2 {
            return Ok(lo + c as f64 / fine);
        }
    }
    Ok(at)
}

/// Where shared_start() compares the picture: the pairs, from, to. None when fewer than two neighbours share the sound.
fn compared(duration: f64, me: &Heard, near: &[Heard], guess: f64) -> Option<(Vec<Pair>, f64, f64)> {
    let found = line_up(me, near, guess);
    if found.len() < 2 {
        return None;
    }
    let music = median(&found.iter().map(|f| f.1).collect::<Vec<_>>());
    let hi = duration.min((guess + 10.0).max(music + 45.0));
    let lo = 0f64.max(music - LEAD).max(hi - LONGEST);
    Some((found.into_iter().map(|f| f.0).collect(), lo, hi))
}

/// Tells the films what shared_start() will look at when it is asked with this guess.
pub fn expect_start(films: &dyn Films, file: usize, duration: f64, me: &Heard, near: &[Heard], guess: f64) {
    if let Some((pairs, lo, hi)) = compared(duration, me, near, guess) {
        expect_beside(films, file, &pairs, lo, hi - lo);
    }
}

/// (start in seconds, pairs) or None when fewer than two neighbours agree.
pub fn shared_start(films: &dyn Films, file: usize, duration: f64, me: &Heard, near: &[Heard], guess: f64) -> Answer<Option<(f64, Vec<Pair>)>> {
    let Some((mut pairs, lo, hi)) = compared(duration, me, near, guess) else { return Ok(None) };
    let common = |firsts: Vec<usize>| {
        let votes: Vec<f64> = firsts.into_iter().map(|k| lo + k as f64 / FPS_).collect();
        let middle = if votes.len() >= 2 { median(&votes) } else { 0.0 };
        (votes.iter().filter(|&v| (v - middle).abs() <= 1.0).count() >= 2).then_some(middle)
    };
    let (clip, others) = side_by_side(films, file, &pairs, lo, hi - lo)?;
    let mine = patterns(&clip);
    let at = match common(in_step(&mine, &others).iter().filter_map(|s| first_equal(s, FPS)).collect()) {
        Some(at) => at,
        None => {
            let moved = drifted(&clip, &mine, &others);
            pairs = moved.iter().map(|m| m.0).collect();
            let Some(at) = common(moved.iter().map(|m| m.1).collect()) else { return Ok(None) };
            at
        }
    };
    let at = shared_cut(films, file, at, &pairs)?;
    // The story ends where the picture goes black, and that gap can be longer in one episode than in another.
    let lo = (at - 6.0).max(0.0);
    let (clip, cut) = (grab(films, file, lo, at - lo + 1.0, FPS)?, ((at - lo) * FPS_).round_ties_even() as usize);
    Ok(Some((at - black_before(&clip.part(0..cut), &clip.part(cut..usize::MAX)) as f64 / FPS_, pairs)))
}
