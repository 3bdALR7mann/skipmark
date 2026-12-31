//! The opening: the sound most neighbours share, and the picture at both ends of it. And the music shared at the end of the files.
use crate::credits::{CARD, Music, logo_mask};
use crate::films::{Answer, Fault, Films, Found, More, Pair, window};
use crate::intro::{LAG, Run, STEP, Sound, compare, consensus, cover, exact_runs, middle};
use crate::num::{round3, stretches};
use crate::picture::Shape;
use crate::refine::{Side, dark_scene, expect_edge, fade_in, opening_edge, same_moment, shared_card};
use crate::shared::{
    FPS, black_until, closest_pairs, count, equal_frames, expect_opening, opening_last, opening_pairs, opening_start, own_picture, same_opening,
};
use crate::titles::find_title;
use std::sync::Arc;

const FPS_: f64 = FPS as f64;

/// A neighbour and its sound.
pub type Near = (usize, Arc<Sound>);

/// Stretches of end audio shared with at least 40 % of the neighbours.
pub fn tail_runs(a: &Arc<Sound>, others: &[Arc<Sound>]) -> Vec<Music> {
    if others.len() < 2 {
        return Vec::new();
    }
    let each: Vec<_> = others.iter().map(|b| compare(a, b)).collect();
    let cover = cover(each.iter().map(|c| c.0.as_slice()), a.items.len());
    let need = ((others.len() as f64 * 0.4).ceil() as i32).max(2);
    let mut out: Vec<Music> = Vec::new();
    for (s, e) in stretches(cover.iter().map(|&c| c >= need)) {
        let (from, to, share) = (s as f64 * STEP, e as f64 * STEP, middle(&cover[s..e]) / others.len() as f64);
        match out.last_mut() {
            Some(last) if from - last.to <= 10.0 => (last.to, last.share) = (to, last.share.max(share)),
            _ => out.push(Music { from, to, share }),
        }
    }
    out.retain(|r| r.to - r.from >= 12.0);
    out
}

/// The neighbours whose picture is the same through this part of the opening, without a scene in it and up to its outer edge.
/// edge: the side on which the story is.
fn runs_along(films: &dyn Films, file: usize, (lo, hi): (f64, f64), edge: Side, pairs: &[Pair]) -> Answer<Vec<usize>> {
    let mut out = Vec::new();
    for part in pairs.chunks(3) {
        for (pair, same) in part.iter().zip(equal_frames(films, file, part, lo, hi - lo, FPS, true)?) {
            let n = same.len();
            if (n as f64) < 0.8 * (hi - lo) * FPS_ || n == 0 {
                continue;
            }
            let last = if edge == Side::Start { &same[..n.min(5 * FPS)] } else { &same[n.saturating_sub(5 * FPS)..] };
            let hole = same.split(|&s| s).map(<[bool]>::len).max().unwrap_or(n);
            if count(&same) as f64 / n as f64 >= 0.5 && count(last) as f64 / last.len() as f64 >= 0.4 && hole <= 5 * FPS {
                out.push(pair.file);
            }
        }
        if out.len() >= 2 {
            break;
        }
    }
    Ok(out)
}

/// A version of the opening that only two episodes have: the neighbour that carries the added part must show the same picture for
/// half of the time, and nearly all neighbours must share half a minute of sound.
fn only_partner(films: &dyn Films, file: usize, (start, end): (f64, f64), pairs: &[Pair], along: &[usize], asked: usize) -> Answer<bool> {
    if end - start < 30.0 || (pairs.len() as f64) < (0.8 * asked as f64).max(5.0) {
        return Ok(false);
    }
    let half = (end - start).min(40.0) / 2.0;
    let pairs: Vec<Pair> = pairs.iter().filter(|p| along.contains(&p.file)).copied().collect();
    let same = equal_frames(films, file, &pairs, (start + end) / 2.0 - half, 2.0 * half, FPS, true)?;
    Ok(same.iter().any(|x| count(x) as f64 >= half * FPS_))
}

/// (start, end, support) of a sound.
type Shared = Option<(f64, f64, i64)>;

/// The sound most neighbours share, or None. Two pieces of it are taken as one only when the picture is
/// the same in the added part too: music of the opening that plays under a scene before it is story.
fn shared_sound(films: &dyn Films, file: usize, a: &Arc<Sound>, others: &[Near], report: &mut dyn FnMut(Fault)) -> Shared {
    let each: Vec<Vec<Run>> = others.iter().map(|(_, b)| exact_runs(a, b)).collect();
    let (whole, safe) = (consensus(&each, a.items.len(), true), consensus(&each, a.items.len(), false));
    let (s, e, _) = whole?;
    if whole == safe {
        return whole;
    }
    let (left, right) = match safe {
        Some((from, to, _)) if s - 1.0 <= from && to <= e + 1.0 => (from, to),
        _ => ((s + e) / 2.0, (s + e) / 2.0),
    };
    let proven = |(lo, hi, edge): (f64, f64, Side)| -> Answer<bool> {
        if hi - lo <= 1.0 {
            return Ok(true);
        }
        let along = runs_along(films, file, (lo + LAG, hi + LAG), edge, &opening_pairs(a, others, (lo + hi) / 2.0, others.len()))?;
        if along.len() >= 2 {
            return Ok(true);
        }
        let pairs = opening_pairs(a, others, (s + e) / 2.0, others.len());
        Ok(!along.is_empty() && only_partner(films, file, (s + LAG, e + LAG), &pairs, &along, others.len())?)
    };
    let both = [(s, left, Side::Start), (right, e, Side::End)].into_iter().try_fold(true, |all, piece| Ok(all && proven(piece)?));
    match both {
        Ok(true) => whole,
        Ok(false) => safe,
        Err(e) => {
            // The picture cannot be read now: only what the sound proves by itself.
            report(e);
            safe
        }
    }
}

/// Is there text that stays in its place on what this episode shows alone, and no channel logo? Without it that is the first shot of
/// the story, cut on the last beat of the music.
fn lettering(films: &dyn Films, file: usize, start: f64, end: f64, duration: f64) -> Answer<bool> {
    let logo = logo_mask(films, file, duration)?;
    let pictures = films.pictures(file, window(start + 0.3, (end - start - 0.5).max(0.5), (2, 1), Shape::Color))?;
    let maps: Vec<Vec<bool>> = films.text_maps(&pictures)?.iter().map(|m| m.iter().zip(&logo).map(|(&m, &l)| m && !l).collect()).collect();
    let stays = |w: &[Vec<bool>]| {
        let least = count(&w[0]).min(count(&w[1]));
        least >= CARD && w[0].iter().zip(&w[1]).filter(|&(&p, &q)| p && q).count() as f64 >= 0.5 * least as f64
    };
    let cards = maps.iter().filter(|m| count(m) >= CARD).count();
    Ok(maps.windows(2).any(stays) && cards as f64 >= (maps.len() as f64 / 3.0).max(2.0))
}

/// others: the neighbours and their sound. report: called with the error of a check that is not needed for an answer.
pub fn find_intro(
    films: &dyn Films,
    file: usize,
    duration: f64,
    a: &Arc<Sound>,
    others: &[Near],
    report: &mut dyn FnMut(Fault),
) -> Answer<Option<Found>> {
    if others.len() < 2 {
        return Ok(None);
    }
    let Some((s, e, support)) = shared_sound(films, file, a, others, report) else { return Ok(None) };
    let (s, e) = (s + LAG, e + LAG);
    if support < 2 {
        return Ok(None);
    }
    expect_opening(films, file, (s, e), a, others);
    expect_edge(films, file, s, Side::Start, duration);
    expect_edge(films, file, e, Side::End, duration);
    // Two neighbours are enough even in a season where most episodes have no opening, because the picture must agree as well.
    let same = same_opening(films, file, s, e, &opening_pairs(a, others, (s + e) / 2.0, others.len()), others.len())?;
    if same.is_empty() {
        return Ok(None);
    }
    // The edges are compared with neighbours that have this version first.
    let mut others = others.to_vec();
    others.sort_by_key(|o| !same.contains(&o.0));
    let edge = |t: f64, side: Side, exact: bool, pairs: &[Pair]| opening_edge(films, file, t, side, duration, exact, pairs);
    let (mut t0, why) = edge(s, Side::Start, false, &[])?;
    let mut w0 = String::from(why);
    if why != "file start"
        && let Some(seen) = opening_start(films, file, s, &closest_pairs(a, &others, s))?
    {
        let (t, why) = edge(seen, Side::Start, true, &[])?;
        (t0, w0) = (t, format!("shared {why}"));
    }
    let pairs = closest_pairs(a, &others, e);
    let (mut t1, why) = edge(e, Side::End, false, &pairs)?;
    let mut w1 = String::from(why);
    // What the end was looked for with.
    let mut at = (e, false);
    if let Some(seen) = opening_last(films, file, e, &pairs)? {
        if t1 < seen - 0.4 {
            // The titles are still on screen there.
            let (t, why) = edge(seen, Side::End, true, &pairs)?;
            (t1, w1, at) = (t, format!("shared {why}"), (seen, true));
        } else if seen >= e - 0.5 && t1 > seen + 0.7 {
            // Sound and picture both end here, so a black gap further on belongs to the story.
            let (t2, why) = edge(seen, Side::End, true, &pairs)?;
            if why != "picture" {
                (t1, w1, at) = (t2, format!("shared {why}"), (seen, true));
            } else if let Some(dark) = dark_scene(films, file, seen, t1)?.filter(|&dark| dark < t1 - 0.4) {
                (t1, w1) = (dark, "dark scene".into());
            }
        } else if t1 > seen + 0.7 && own_picture(films, file, seen, t1)? {
            // The music goes on over the first scene, or the opening has a last shot of its own. The second one ends with the music.
            let clear = (why == "cut" || why == "black") && (t1 - e).abs() <= 0.7;
            let (t2, other) = edge(seen, Side::End, true, &pairs)?;
            let own = same_moment(films, file, seen, t1, why, &pairs, e + 1.5)?
                && lettering(films, file, seen, t1, duration).unwrap_or_else(|e| {
                    report(e);
                    false
                });
            if own {
                w1 = format!("own card {why}");
            } else if t2 - t0 >= 12.0 && (seen >= e - 10.0 || !clear) {
                (t1, w1, at) = (t2, format!("own picture {other}"), (seen, true));
            } else if !(clear || (why == "black" && t1 > e && black_until(films, file, e, t1)?)) {
                return Ok(None);
            }
        }
    }
    if t1 - t0 < 12.0 {
        return Ok(None);
    }
    let mut black_end = w1.contains("black");
    // The end of a card to the exact picture.
    let read_out = |t: f64| -> Answer<(f64, bool)> {
        let (t2, why) = edge(t, Side::End, true, &[])?;
        Ok(if (t2 - t).abs() <= 0.5 { (t2, why == "black") } else { (t, true) })
    };
    let mut card = None;
    if black_end {
        // Small lettering counts as black: look in front of it, not behind it.
        let bare = edge(at.0, Side::End, at.1, &[])?.0;
        if t0 + 12.0 <= bare && bare < t1 - 0.5 {
            card = shared_card(films, file, bare, &pairs, true)?;
        }
    }
    if card.is_none() {
        card = shared_card(films, file, t1, &pairs, true)?;
    }
    if let Some(title) = card.filter(|c| c.shared) {
        // One more title of the opening.
        let (t2, black) = read_out(title.end)?;
        if t2 > t1 {
            (t1, black_end) = (t2, black);
        }
        card = shared_card(films, file, t1, &pairs, false)?.filter(|c| !c.shared);
    }
    let mut more = More::Nothing;
    if let Some(card) = card.filter(|c| c.start - t0 >= 12.0) {
        // Something to read: the opening ends in front of it, past_card() goes behind it.
        t1 = card.start;
        w1 += "+card";
        let (read, black) = read_out(card.end)?;
        let faded = if black_end || black { fade_in(films, file, read)? } else { read };
        more = More::CardEnd(round3(if faded > t1 + 1.0 { faded } else { read }));
    } else if black_end {
        t1 = fade_in(films, file, t1)?;
    }
    Ok(Some(Found {
        start: round3(t0),
        end: round3(t1),
        confidence: if support as f64 / others.len() as f64 >= 0.6 { "high" } else { "medium" },
        method: format!("audio {support}/{}+{w0}/{w1}", others.len()),
        more,
    }))
}

/// sound: that of this file, or nothing. heads: the neighbours with sound. others: all whose picture can be read.
pub fn find_opening(
    films: &dyn Films,
    file: usize,
    duration: f64,
    sound: Option<&Arc<Sound>>,
    heads: &[Near],
    others: &[usize],
    report: &mut dyn FnMut(Fault),
) -> Answer<Option<Found>> {
    if let Some(sound) = sound
        && let Some(found) = find_intro(films, file, duration, sound, heads, report)?
    {
        return Ok(Some(found));
    }
    find_title(films, file, others, report)
}
