//! Work on small pictures, with the same numbers OpenCV gives.
use crate::num::{Levels, dot64};
use crate::sys::ln;
use std::ops::Range;

/// Grey pictures of one size, one after the other.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Clip {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl Clip {
    pub fn new(width: usize, height: usize) -> Clip {
        Clip { width, height, data: Vec::new() }
    }

    pub fn size(&self) -> usize {
        self.width * self.height
    }

    pub fn len(&self) -> usize {
        if self.size() == 0 { 0 } else { self.data.len() / self.size() }
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn frame(&self, k: usize) -> &[u8] {
        &self.data[k * self.size()..(k + 1) * self.size()]
    }

    pub fn frames(&self) -> std::slice::ChunksExact<'_, u8> {
        self.data.chunks_exact(self.size().max(1))
    }

    /// Some of the pictures; places after the end are left out.
    pub fn part(&self, range: Range<usize>) -> Clip {
        let end = range.end.min(self.len());
        let begin = range.start.min(end);
        Clip { width: self.width, height: self.height, data: self.data[begin * self.size()..end * self.size()].to_vec() }
    }
}

/// Every point replaced by the mean of the `side` x `side` points around it; at the edge the picture goes on as in a mirror.
pub fn blur(a: &[u8], width: usize, height: usize, side: usize) -> Vec<f32> {
    let part = 1.0 / (side * side) as f64;
    box_sums(a, width, height, side).into_iter().map(|sum| (f64::from(sum) * part) as f32).collect()
}

/// The sums of the points in a square around every point.
pub fn box_sums(a: &[u8], width: usize, height: usize, side: usize) -> Vec<u32> {
    let by = side / 2;
    let columns: Vec<usize> = (0..width + 2 * by).map(|k| mirror(k as i64 - by as i64, width)).collect();
    let mut rows = vec![0u32; width * height];
    for (row, sums) in a.chunks_exact(width).zip(rows.chunks_exact_mut(width)) {
        if width > 2 * by {
            for (k, sum) in sums.iter_mut().enumerate() {
                *sum = if k >= by && k + by < width {
                    row[k - by..=k + by].iter().map(|&v| u32::from(v)).sum()
                } else {
                    columns[k..k + side].iter().map(|&x| u32::from(row[x])).sum()
                };
            }
        } else {
            for (k, sum) in sums.iter_mut().enumerate() {
                *sum = columns[k..k + side].iter().map(|&x| u32::from(row[x])).sum();
            }
        }
    }
    let mut out = vec![0u32; width * height];
    for (y, sums) in out.chunks_exact_mut(width).enumerate() {
        for k in 0..side {
            let from = mirror((y + k) as i64 - by as i64, height);
            for (sum, v) in sums.iter_mut().zip(&rows[from * width..]) {
                *sum += v;
            }
        }
    }
    out
}

/// The place inside `0..n` that is seen at `k` when both ends are mirrors.
fn mirror(mut k: i64, n: usize) -> usize {
    let last = n as i64 - 1;
    if last <= 0 {
        return 0;
    }
    while k < 0 || k > last {
        k = if k < 0 { -k } else { 2 * last - k };
    }
    k as usize
}

/// The marked points and everything at most `by` away from them.
pub fn grow(mask: &[bool], width: usize, height: usize, by: usize) -> Vec<bool> {
    let mut rows = vec![false; mask.len()];
    for (from, to) in mask.chunks_exact(width).zip(rows.chunks_exact_mut(width)) {
        for k in 0..width {
            if from[k] {
                to[k.saturating_sub(by)..(k + by + 1).min(width)].fill(true);
            }
        }
    }
    let mut out = vec![false; mask.len()];
    for y in 0..height {
        for near in y.saturating_sub(by)..(y + by + 1).min(height) {
            for (to, &from) in out[y * width..(y + 1) * width].iter_mut().zip(&rows[near * width..]) {
                *to |= from;
            }
        }
    }
    out
}

/// How evenly the numbers of a picture are spread over all 256 levels: 0 = one colour, 1 = noise.
pub fn entropy(levels: &[u32; 256]) -> f64 {
    let total = levels.iter().map(|&c| u64::from(c)).sum::<u64>() as f64;
    let share: Vec<f64> = levels.iter().filter(|&&c| c > 0).map(|&c| f64::from(c) / total).collect();
    let logs: Vec<f64> = share.iter().map(|&p| ln(p)).collect();
    -dot64(&share, &logs) / ln(256.0)
}

pub fn entropy_of(a: &[u8]) -> f64 {
    entropy(Levels::of(a).counts())
}

/// A colour picture of 640 x 360 (blue, green, red) as 64 x 36 grey points: every point is the mean of 10 x 10.
pub fn tenth(bgr: &[u8], width: usize, height: usize) -> Vec<u8> {
    let (w, h) = (width / 10, height / 10);
    let mut sums = vec![0i32; w * h];
    for (y, row) in bgr.chunks_exact(width * 3).take(h * 10).enumerate() {
        for (sum, ten) in sums[y / 10 * w..][..w].iter_mut().zip(row.as_chunks::<30>().0) {
            *sum += ten.as_chunks().0.iter().map(grey).sum::<i32>();
        }
    }
    sums.into_iter().map(|sum| (sum as f32 * 0.01).round_ties_even() as u8).collect()
}

/// One point of `cvtColor(..., COLOR_BGR2GRAY)`.
fn grey(p: &[u8; 3]) -> i32 {
    let [blue, green, red] = p.map(i32::from);
    (blue * 3735 + green * 19235 + red * 9798 + (1 << 14)) >> 15
}

/// Where a line of the resized picture comes from: two lines of the old one and how much of each, 2048 = all.
struct Step {
    first: usize,
    second: usize,
    much: [i32; 2],
}

fn steps(from: usize, to: usize, columns: bool) -> Vec<Step> {
    let scale = 1.0 / (to as f64 / from as f64);
    let last = from as i64 - 1;
    let step = |k: usize| {
        let place = ((k as f64 + 0.5) * scale - 0.5) as f32;
        let (mut at, mut part) = (place.floor() as i64, place - place.floor());
        if columns && (at < 0 || at >= last) {
            (at, part) = (at.clamp(0, last), 0.0);
        }
        let much = [1.0 - part, part].map(|p| (p * 2048.0).round_ties_even() as i32);
        Step { first: at.clamp(0, last) as usize, second: (at + 1).clamp(0, last) as usize, much }
    };
    (0..to).map(step).collect()
}

/// What `cv2.dnn.blobFromImage(bgr, 1.0, (to_width, to_height), mean, swapRB=True)` gives: red, green, blue, each without its mean.
pub fn blob(bgr: &[u8], (width, height): (usize, usize), (to_width, to_height): (usize, usize), mean: [f32; 3], out: &mut [f32]) {
    let (columns, rows) = (steps(width, to_width, true), steps(height, to_height, false));
    // Every line of the old picture is used by at most two lines of the new one, so it is made once, when it is needed.
    let mut lines: Vec<Option<Vec<i32>>> = vec![None; height];
    let line = |y: usize| -> Vec<i32> {
        let row = &bgr[y * width * 3..(y + 1) * width * 3];
        if width == to_width {
            return row.iter().map(|&v| i32::from(v) * 2048).collect();
        }
        columns
            .iter()
            .flat_map(|s| (0..3).map(move |c| i32::from(row[s.first * 3 + c]) * s.much[0] + i32::from(row[s.second * 3 + c]) * s.much[1]))
            .collect()
    };
    let (red, rest) = out.split_at_mut(to_width * to_height);
    let (green, blue) = rest.split_at_mut(to_width * to_height);
    let planes = red.chunks_exact_mut(to_width).zip(green.chunks_exact_mut(to_width)).zip(blue.chunks_exact_mut(to_width));
    for (s, ((red, green), blue)) in rows.iter().zip(planes) {
        for y in [s.first, s.second] {
            if lines[y].is_none() {
                lines[y] = Some(line(y));
            }
        }
        let (Some(a), Some(b)) = (&lines[s.first], &lines[s.second]) else { continue };
        let mix = |p: &[i32; 3], q: &[i32; 3], c: usize| ((((s.much[0] * (p[c] >> 4)) >> 16) + ((s.much[1] * (q[c] >> 4)) >> 16) + 2) >> 2) as f32;
        for (k, (p, q)) in a.as_chunks().0.iter().zip(b.as_chunks().0).enumerate() {
            blue[k] = mix(p, q, 0) - mean[2];
            green[k] = mix(p, q, 1) - mean[1];
            red[k] = mix(p, q, 2) - mean[0];
        }
        if s.first > 0 {
            lines[s.first - 1] = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_edge_is_a_mirror() {
        assert_eq!([-2, -1, 0, 3, 4, 5].map(|k| mirror(k, 4)), [2, 1, 0, 3, 2, 1]);
        assert_eq!(mirror(5, 1), 0);
        // 1 2 3 becomes 2 1 2 3 2
        assert_eq!(box_sums(&[1, 2, 3], 3, 1, 3), [15, 18, 21]);
        assert_eq!(blur(&[9; 12], 4, 3, 3), [9.0; 12]);
    }

    #[test]
    fn marks_grow_in_all_directions() {
        let mut mask = vec![false; 25];
        mask[0] = true;
        let got = grow(&mask, 5, 5, 1);
        assert_eq!(crate::num::places(got), [0, 1, 5, 6]);
    }

    #[test]
    fn parts_of_a_clip() {
        let clip = Clip { width: 2, height: 1, data: vec![1, 2, 3, 4, 5, 6] };
        assert_eq!((clip.len(), clip.frame(1)), (3, &[3u8, 4][..]));
        assert_eq!(clip.part(1..9).data, [3, 4, 5, 6]);
        assert!(clip.part(7..9).is_empty());
    }

    #[test]
    fn a_plain_picture_stays_plain() {
        assert_eq!(entropy_of(&[7; 100]), 0.0);
        let mut out = vec![0.0; 3 * 4 * 4];
        blob(&[50; 5 * 5 * 3], (5, 5), (4, 4), [10.0, 20.0, 30.0], &mut out);
        assert_eq!((out[0], out[16], out[47]), (40.0, 30.0, 20.0));
    }
}
