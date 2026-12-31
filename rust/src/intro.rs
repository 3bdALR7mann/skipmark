//! The opening: sound that repeats between the episodes of one season (Chromaprint fingerprints).
use crate::io::lock;
use crate::num::{argmax, median, places, split, stretches};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

/// Seconds between two items of a fingerprint.
pub const STEP: f64 = 1365.0 / 11025.0;
/// Differing bits (of 32) still counted as the same sound.
const MAX_BITS: u32 = 8;
/// Longest mismatch bridged inside one run: three seconds.
const GAP: usize = (3.0 / STEP) as usize;
/// Differing bits between unrelated sounds (12 to 16 in practice).
const OTHER: f64 = 13.0;
/// One item listens to the 2.5 s after its own time, so an edge shows up this much too early.
pub const LAG: f64 = 1.2;
const MIN_LEN: f64 = 15.0;
const MAX_LEN: f64 = 240.0;
/// Seconds inside an opening that may sound different in most of the episodes.
const BREAK: f64 = 10.0;

/// A run of items: the first, and the first that does not belong to it any more.
pub type Run = (usize, usize);

/// The fingerprint of a stretch of sound.
#[derive(Debug, Default)]
pub struct Sound {
    pub items: Vec<u32>,
    /// The items in order, each with its place.
    order: OnceLock<Vec<(u32, u32)>>,
}

impl Sound {
    pub fn new(items: Vec<u32>) -> Arc<Sound> {
        Arc::new(Sound { items, order: OnceLock::new() })
    }

    fn order(&self) -> &[(u32, u32)] {
        self.order.get_or_init(|| {
            let mut all: Vec<(u32, u32)> = self.items.iter().zip(0..).map(|(&v, k)| (v, k)).collect();
            all.sort_unstable();
            all
        })
    }
}

/// Offsets (place in b minus place in a) with the most identical items.
pub fn candidate_shifts(a: &Sound, b: &Sound) -> Vec<i64> {
    let zero = a.items.len();
    let mut votes = vec![0i32; zero + b.items.len()];
    let mut theirs = b.order().chunk_by(|x, y| x.0 == y.0).peekable();
    for mine in a.order().chunk_by(|x, y| x.0 == y.0) {
        while theirs.next_if(|t| t[0].0 < mine[0].0).is_some() {}
        // Values that match everywhere, like silence, say nothing.
        let Some(same) = theirs.peek().filter(|t| t[0].0 == mine[0].0 && t.len() < 40) else { continue };
        for (_, i) in mine {
            for (_, k) in *same {
                votes[*k as usize + zero - *i as usize] += 1;
            }
        }
    }
    let n = votes.len();
    let beside = |k: usize| if k > 0 { votes[k - 1] } else { 0 } + votes[k] + votes.get(k + 1).unwrap_or(&0);
    let mut smooth: Vec<i32> = (0..n).map(beside).collect();
    let mut out = Vec::new();
    while out.len() < 12 && n > 0 {
        let top = argmax(smooth.iter().copied());
        if smooth[top] < 4 {
            break;
        }
        // Beside a sharp peak the sum of three is as high as on it.
        let near = top.saturating_sub(1);
        let k = near + argmax(votes[near..(top + 2).min(n)].iter().copied());
        out.push(k as i64 - zero as i64);
        smooth[k.saturating_sub(3)..(k + 4).min(n)].fill(0);
    }
    out
}

/// Matching stretches at one offset, as places in a.
pub fn runs(a: &[u32], b: &[u32], shift: i64) -> Vec<Run> {
    let (s, e) = ((-shift).max(0), (a.len() as i64).min(b.len() as i64 - shift));
    if ((e - s) as f64) < MIN_LEN / STEP {
        return Vec::new();
    }
    let (s, e) = (s as usize, e as usize);
    let theirs = &b[(s as i64 + shift) as usize..];
    let hit = places(a[s..e].iter().zip(theirs).map(|(x, y)| (x ^ y).count_ones() <= MAX_BITS));
    let long = |part: &&[usize]| {
        let length = part[part.len() - 1] - part[0] + 1;
        length as f64 * STEP >= MIN_LEN && part.len() as f64 / length as f64 >= 0.5
    };
    split(&hit, GAP).filter(long).map(|part| (part[0] + s, part[part.len() - 1] + s + 1)).collect()
}

/// Where two episodes sound the same: (runs in a, runs in b), pair by pair.
pub type Compared = Arc<(Vec<Run>, Vec<Run>)>;

type Pair = (Arc<Sound>, Arc<Sound>, Compared);

/// The last comparisons: one analysis asks for the same pair several times.
static SEEN: Mutex<VecDeque<Pair>> = Mutex::new(VecDeque::new());

pub fn compare(a: &Arc<Sound>, b: &Arc<Sound>) -> Compared {
    if let Some(hit) = lock(&SEEN).iter().find(|(x, y, _)| Arc::ptr_eq(x, a) && Arc::ptr_eq(y, b)) {
        return hit.2.clone();
    }
    let (mut in_a, mut in_b) = (Vec::new(), Vec::new());
    for shift in candidate_shifts(a, b) {
        for (s, e) in runs(&a.items, &b.items, shift) {
            in_a.push((s, e));
            in_b.push(((s as i64 + shift) as usize, (e as i64 + shift) as usize));
        }
    }
    let found = Arc::new((in_a, in_b));
    let mut seen = lock(&SEEN);
    while seen.len() >= 64 {
        seen.pop_front();
    }
    seen.push_back((a.clone(), b.clone(), found.clone()));
    found
}

/// compare() with the ends cut back to where the sound really is the same.
///
/// compare() bridges short gaps, so a chance likeness up to 3 s away gets glued to the opening and pulls its start into the story.
/// Here every item counts for the run when it is alike and against it when it is not, and the best stretch wins.
pub fn exact_runs(a: &Arc<Sound>, b: &Arc<Sound>) -> Vec<Run> {
    let both = compare(a, b);
    let mut out = Vec::new();
    for (&(s, e), &(other, _)) in both.0.iter().zip(&both.1) {
        let bits: Vec<f64> = a.items[s..e].iter().zip(&b.items[other..]).map(|(x, y)| f64::from((x ^ y).count_ones())).collect();
        let fair = (median(&bits) + OTHER) / 2.0;
        // All sums are whole quarters, so nothing is rounded here.
        let (mut total, mut sum) = (vec![0.0], 0.0);
        total.extend(bits.iter().map(|b| {
            sum += fair - b;
            sum
        }));
        let mut low = f64::INFINITY;
        let last = argmax(total.iter().map(|&v| {
            low = low.min(v);
            v - low
        }));
        let first = argmax(total[..=last].iter().map(|v| -v));
        if (last - first) as f64 * STEP >= MIN_LEN {
            out.push((s + first, s + last));
        }
    }
    out
}

/// `each`: one list of runs per other episode. Returns (start, end, support) in seconds.
/// `bridge`: join two pieces with other sound between them. The caller must see that the joined piece shows the opening too.
pub fn consensus(each: &[Vec<Run>], n: usize, bridge: bool) -> Option<(f64, f64, i64)> {
    let cover = cover(each.iter().map(Vec::as_slice), n);
    if each.iter().all(Vec::is_empty) {
        return None;
    }
    let most = f64::from(cover.iter().copied().max().unwrap_or(0));
    let mut levels = [0.5, 0.75].map(|f| ((most * f).ceil() as i32).max(1)).to_vec();
    levels.dedup();
    let mut best: Option<(f64, f64, f64, i64)> = None;
    for level in levels {
        let mut parts: Vec<Run> = Vec::new();
        for (s, e) in stretches(cover.iter().map(|&c| c >= level)) {
            // Some episodes have other sound for a few seconds inside the opening. Two that go through show that it is one piece.
            match parts.last_mut() {
                Some(last)
                    if bridge
                        && (s - last.1) as f64 * STEP <= BREAK
                        && cover[last.1..s].iter().all(|&c| c >= 2)
                        && (e - last.0) as f64 * STEP <= MAX_LEN =>
                {
                    last.1 = e;
                }
                _ => parts.push((s, e)),
            }
        }
        for (s, e) in parts {
            let seconds = (e - s) as f64 * STEP;
            if (MIN_LEN..=MAX_LEN).contains(&seconds) {
                let score = cover[s..e].iter().map(|&c| i64::from(c)).sum::<i64>() as f64 * STEP;
                if best.is_none_or(|b| score > b.0) {
                    best = Some((score, s as f64 * STEP, e as f64 * STEP, middle(&cover[s..e]) as i64));
                }
            }
        }
    }
    best.map(|b| (b.1, b.2, b.3))
}

/// How many of the episodes have a run at every place.
pub fn cover<'a>(each: impl IntoIterator<Item = &'a [Run]>, n: usize) -> Vec<i32> {
    let mut cover = vec![0; n + 1];
    for runs in each {
        let mut mask = vec![false; n + 1];
        for &(s, e) in runs {
            mask[s..e].fill(true);
        }
        cover.iter_mut().zip(mask).for_each(|(c, m)| *c += i32::from(m));
    }
    cover
}

pub fn middle(a: &[i32]) -> f64 {
    let mut a = a.to_vec();
    a.sort_unstable();
    (f64::from(a[(a.len() - 1) / 2]) + f64::from(a[a.len() / 2])) / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers without any order, the same for the same seed.
    fn noise(seed: u32, n: usize) -> Vec<u32> {
        let mut x = seed.wrapping_mul(2_654_435_761) | 1;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        (0..n).map(|_| next()).collect()
    }

    fn with(seed: u32, before: usize, shared: &[u32], after: usize) -> Arc<Sound> {
        Sound::new([noise(seed, before), shared.to_vec(), noise(seed + 100, after)].concat())
    }

    #[test]
    fn the_shared_part_is_found_in_every_episode() {
        let song = noise(7, 400);
        let all = [with(1, 100, &song, 900), with(2, 350, &song, 700), with(3, 20, &song, 800)];
        let each: Vec<Vec<Run>> = all[1..].iter().map(|b| exact_runs(&all[0], b)).collect();
        assert_eq!(each, [[(100, 500)], [(100, 500)]]);
        let (start, end, support) = consensus(&each, all[0].items.len(), true).unwrap();
        assert_eq!((start, end, support), (100.0 * STEP, 500.0 * STEP, 2));
        assert_eq!(compare(&all[0], &all[1]).1, [(350, 750)]);
    }

    #[test]
    fn nothing_shared_is_no_opening() {
        let (a, b) = (Sound::new(noise(1, 1000)), Sound::new(noise(2, 1000)));
        assert!(compare(&a, &b).0.is_empty());
        assert_eq!(consensus(&[vec![], vec![]], 1000, true), None);
        assert_eq!(consensus(&[vec![(0, 50)]], 1000, true), None);
    }

    #[test]
    fn two_pieces_are_one_only_with_a_bridge() {
        let each = vec![vec![(100, 300), (330, 500)], vec![(100, 500)], vec![(100, 500)], vec![(100, 300), (330, 500)]];
        assert_eq!(consensus(&each, 1000, true).map(|c| c.1), Some(500.0 * STEP));
        let parts = vec![vec![(100, 300), (330, 500)], vec![(100, 300), (330, 500)], vec![(100, 500)], vec![(100, 300), (330, 500)]];
        assert_eq!(consensus(&parts, 1000, false).map(|c| c.1), Some(300.0 * STEP));
    }

    #[test]
    fn no_sound_at_all() {
        let (a, b) = (Sound::new(vec![]), Sound::new(vec![]));
        assert!(candidate_shifts(&a, &b).is_empty());
        assert!(runs(&a.items, &b.items, 0).is_empty());
    }
}
