//! Sums, middles and percentiles exactly as numpy works them out. The detectors were tuned with its numbers, so a limit that is met by the
//! last bit there has to be met here too.
//!
//! numpy adds up halves of halves, and in a piece of up to 128 numbers eight sums side by side. Single precision stays single precision.

/// Longest piece that is added up in one go.
const PIECE: usize = 128;

macro_rules! sums {
    ($t:ty, $sum:ident, $dot:ident, $piece:ident, $mean:ident) => {
        #[inline]
        fn $piece(a: &[$t], b: &[$t]) -> $t {
            if a.len() < 8 {
                return a.iter().zip(b).fold(-0.0, |sum, (x, y)| sum + x * y);
            }
            let (left, right) = (a.chunks_exact(8), b.chunks_exact(8));
            let rest = left.remainder().iter().zip(right.remainder());
            let mut eight = [-0.0; 8];
            for (x, y) in left.zip(right) {
                for k in 0..8 {
                    eight[k] += x[k] * y[k];
                }
            }
            let [a, b, c, d, e, f, g, h]: [$t; 8] = eight;
            rest.fold(((a + b) + (c + d)) + ((e + f) + (g + h)), |sum, (x, y)| sum + x * y)
        }

        /// The sum of the products, number by number.
        pub fn $dot(a: &[$t], b: &[$t]) -> $t {
            let n = a.len();
            if n <= PIECE {
                return $piece(a, b);
            }
            let half = n / 2 / 8 * 8;
            $dot(&a[..half], &b[..half]) + $dot(&a[half..], &b[half..])
        }

        pub fn $sum(a: &[$t]) -> $t {
            let n = a.len();
            if n > PIECE {
                let half = n / 2 / 8 * 8;
                return $sum(&a[..half]) + $sum(&a[half..]);
            }
            if n < 8 {
                return a.iter().fold(-0.0, |sum, x| sum + x);
            }
            let parts = a.chunks_exact(8);
            let rest = parts.remainder();
            let mut eight = [-0.0; 8];
            for x in parts {
                for k in 0..8 {
                    eight[k] += x[k];
                }
            }
            let [a, b, c, d, e, f, g, h]: [$t; 8] = eight;
            rest.iter().fold(((a + b) + (c + d)) + ((e + f) + (g + h)), |sum, x| sum + x)
        }

        pub fn $mean(a: &[$t]) -> $t {
            $sum(a) / a.len() as $t
        }
    };
}

sums!(f32, sum32, dot32, piece32, mean32);
sums!(f64, sum64, dot64, piece64, mean64);

/// `sum()` of plain Python numbers: what every step loses is added up too, and given back at the end.
pub fn total(a: impl IntoIterator<Item = f64>) -> f64 {
    let (mut sum, mut lost) = (0.0f64, 0.0f64);
    for (k, x) in a.into_iter().enumerate() {
        let next = sum + x;
        if k > 0 {
            lost += if sum.abs() >= x.abs() { (sum - next) + x } else { (x - next) + sum };
        }
        sum = next;
    }
    if lost != 0.0 && lost.is_finite() { sum + lost } else { sum }
}

/// `mean` and the standard deviation, with what is left of every number without the mean.
pub struct Spread32 {
    pub mean: f32,
    pub std: f32,
    pub rest: Vec<f32>,
}

pub fn spread32(a: &[f32]) -> Spread32 {
    let mean = mean32(a);
    let rest: Vec<f32> = a.iter().map(|x| x - mean).collect();
    let std = (dot32(&rest, &rest) / a.len() as f32).sqrt();
    Spread32 { mean, std, rest }
}

pub struct Spread64 {
    pub mean: f64,
    pub std: f64,
    pub rest: Vec<f64>,
}

pub fn spread64(a: impl ExactSizeIterator<Item = f64> + Clone) -> Spread64 {
    let all: Vec<f64> = a.collect();
    let mean = mean64(&all);
    let rest: Vec<f64> = all.iter().map(|x| x - mean).collect();
    let std = (dot64(&rest, &rest) / all.len() as f64).sqrt();
    Spread64 { mean, std, rest }
}

/// The standard deviation of whole numbers, in double precision.
pub fn std_of(a: &[u8]) -> f64 {
    spread64(a.iter().map(|&v| f64::from(v))).std
}

/// The sum of whole numbers has no rounding, so the order does not matter.
pub fn mean_of(a: &[u8]) -> f64 {
    a.iter().map(|&v| u64::from(v)).sum::<u64>() as f64 / a.len() as f64
}

/// How often every grey level is there.
pub struct Levels {
    count: [u32; 256],
    n: usize,
}

impl Levels {
    pub fn of(a: &[u8]) -> Levels {
        // Four tables, so that equal neighbours do not wait for each other.
        let mut four = [[0u32; 256]; 4];
        let (parts, rest) = a.as_chunks::<4>();
        for &v in rest {
            four[0][usize::from(v)] += 1;
        }
        for &[p, q, r, s] in parts {
            four[0][usize::from(p)] += 1;
            four[1][usize::from(q)] += 1;
            four[2][usize::from(r)] += 1;
            four[3][usize::from(s)] += 1;
        }
        let count = std::array::from_fn(|k| four[0][k] + four[1][k] + four[2][k] + four[3][k]);
        Levels { count, n: a.len() }
    }

    pub fn counts(&self) -> &[u32; 256] {
        &self.count
    }

    /// The numbers at two places of the sorted row.
    fn pair(&self, first: usize, second: usize) -> (u8, u8) {
        let (a, b) = pair(&self.count, first, second);
        (a as u8, b as u8)
    }

    /// `np.percentile` of whole numbers.
    pub fn percentile(&self, percent: f64) -> f64 {
        let (first, second, t) = place(self.n, percent);
        let (a, b) = self.pair(first, second);
        between(f64::from(a), f64::from(b), t)
    }

    /// `np.percentile` of the same numbers in single precision, for one percentage.
    pub fn percentile32(&self, percent: f64) -> f32 {
        let (first, second, t) = place(self.n, percent);
        let (a, b) = self.pair(first, second);
        between32(f32::from(a), f32::from(b), t)
    }

    pub fn median(&self) -> f64 {
        let (a, b) = self.pair((self.n - 1) / 2, self.n / 2);
        (f64::from(a) + f64::from(b)) / 2.0
    }

    pub fn min(&self) -> u8 {
        self.count.iter().position(|&c| c > 0).unwrap_or(0) as u8
    }

    pub fn max(&self) -> u8 {
        self.count.iter().rposition(|&c| c > 0).unwrap_or(0) as u8
    }

    /// How many are at least this bright.
    pub fn from(&self, level: u8) -> usize {
        self.count[usize::from(level)..].iter().map(|&c| c as usize).sum()
    }
}

/// count: how often every whole number is there. The numbers at two places of the sorted row, the first one not after the second one.
fn pair(count: &[u32], first: usize, second: usize) -> (usize, usize) {
    let (mut seen, mut low) = (0, None);
    for (v, &c) in count.iter().enumerate() {
        seen += c as usize;
        if low.is_none() && seen > first {
            low = Some(v);
        }
        if seen > second {
            return (low.unwrap_or(v), v);
        }
    }
    (count.len() - 1, count.len() - 1)
}

/// How often every sum of 3 x 3 grey levels is there. What it tells is their mean, in single precision as OpenCV has it.
pub struct Soft {
    count: Vec<u32>,
    n: usize,
}

impl Soft {
    pub fn of(sums: &[u32]) -> Soft {
        let mut count = vec![0; 9 * 255 + 1];
        sums.iter().for_each(|&s| count[s as usize] += 1);
        Soft { count, n: sums.len() }
    }

    fn mean(sum: usize) -> f32 {
        (sum as f64 * (1.0 / 9.0)) as f32
    }

    /// `np.percentile` for several percentages at once: the way between two numbers is single precision, the rest is double.
    pub fn percentile(&self, percent: f64) -> f64 {
        let (first, second, t) = place(self.n, percent);
        let (a, b) = pair(&self.count, first, second);
        let (a, b) = (Soft::mean(a), Soft::mean(b));
        let way = f64::from(b - a);
        if t >= 0.5 { f64::from(b) - way * (1.0 - t) } else { f64::from(a) + way * t }
    }

    pub fn min(&self) -> f64 {
        f64::from(Soft::mean(self.count.iter().position(|&c| c > 0).unwrap_or(0)))
    }

    pub fn max(&self) -> f64 {
        f64::from(Soft::mean(self.count.iter().rposition(|&c| c > 0).unwrap_or(0)))
    }
}

/// Where a percentage falls in `n` sorted numbers: between which two, and how far on the way.
pub fn place(n: usize, percent: f64) -> (usize, usize, f64) {
    let at = (n - 1) as f64 * (percent / 100.0);
    if at >= (n - 1) as f64 {
        return (n - 1, n - 1, 1.0);
    }
    let first = at.floor();
    (first as usize, first as usize + 1, at - first)
}

/// The way between two numbers as numpy goes it: from the nearer end.
pub fn between(a: f64, b: f64, t: f64) -> f64 {
    let way = b - a;
    if t >= 0.5 { b - way * (1.0 - t) } else { a + way * t }
}

/// The same with everything in single precision.
pub fn between32(a: f32, b: f32, t: f64) -> f32 {
    let way = b - a;
    if t >= 0.5 { b - way * (1.0 - t) as f32 } else { a + way * t as f32 }
}

/// `np.percentile` of numbers that are not in order.
pub fn percentile(a: &[f64], percent: f64) -> f64 {
    let mut a = a.to_vec();
    a.sort_unstable_by(f64::total_cmp);
    let (first, second, t) = place(a.len(), percent);
    between(a[first], a[second], t)
}

/// `np.percentile` in single precision, for one percentage.
pub fn percentile32(a: &[f32], percent: f64) -> f32 {
    let mut a = a.to_vec();
    a.sort_unstable_by(f32::total_cmp);
    let (first, second, t) = place(a.len(), percent);
    between32(a[first], a[second], t)
}

pub fn median(a: &[f64]) -> f64 {
    let mut a = a.to_vec();
    a.sort_unstable_by(f64::total_cmp);
    (a[(a.len() - 1) / 2] + a[a.len() / 2]) / 2.0
}

/// The middle in single precision.
pub fn median32(a: &[f32]) -> f32 {
    let mut a = a.to_vec();
    a.sort_unstable_by(f32::total_cmp);
    if a.len() % 2 == 1 { a[a.len() / 2] } else { (a[a.len() / 2 - 1] + a[a.len() / 2]) / 2.0 }
}

pub fn max(a: impl IntoIterator<Item = f64>) -> f64 {
    a.into_iter().fold(f64::NEG_INFINITY, f64::max)
}

pub fn min(a: impl IntoIterator<Item = f64>) -> f64 {
    a.into_iter().fold(f64::INFINITY, f64::min)
}

/// The first place of the largest number.
pub fn argmax<T: PartialOrd + Copy>(a: impl IntoIterator<Item = T>) -> usize {
    let mut best: Option<(usize, T)> = None;
    for (k, v) in a.into_iter().enumerate() {
        if best.is_none_or(|b| v > b.1) {
            best = Some((k, v));
        }
    }
    best.map_or(0, |b| b.0)
}

/// Rows of neighbouring places: a new row begins where the step to the next place is longer than `gap`.
pub fn split(hits: &[usize], gap: usize) -> impl Iterator<Item = &[usize]> {
    hits.chunk_by(move |a, b| b - a <= gap)
}

/// The places at which something holds.
pub fn places(on: impl IntoIterator<Item = bool>) -> Vec<usize> {
    on.into_iter().enumerate().filter_map(|(k, v)| v.then_some(k)).collect()
}

/// (first, first that is not any more) of every row of true.
pub fn stretches(on: impl IntoIterator<Item = bool>) -> Vec<(usize, usize)> {
    let (mut out, mut begin, mut n) = (Vec::new(), None, 0);
    for v in on {
        match (v, begin) {
            (true, None) => begin = Some(n),
            (false, Some(b)) => {
                out.push((b, n));
                begin = None;
            }
            _ => {}
        }
        n += 1;
    }
    out.extend(begin.map(|b| (b, n)));
    out
}

/// Thousandths of a number, rounded as Python does for `f"{x:.3f}"` and `round(x, 3)`: from the exact value, halves to the even one.
pub fn thousandths(x: f64) -> i64 {
    let bits = x.to_bits();
    let power = (bits >> 52 & 0x7ff) as i32;
    let digits = u128::from(bits & ((1 << 52) - 1) | if power == 0 { 0 } else { 1 << 52 }) * 1000;
    let shift = power.max(1) - 1075;
    let whole = if shift >= 0 {
        digits.checked_shl(shift.min(60) as u32).unwrap_or(0)
    } else if shift < -120 {
        0
    } else {
        let (down, half) = (-shift as u32, 1u128 << (-shift - 1));
        let (whole, rest) = (digits >> down, digits & ((1 << down) - 1));
        whole + u128::from(rest > half || (rest == half && whole & 1 == 1))
    };
    let whole = i64::try_from(whole).unwrap_or(i64::MAX);
    if x < 0.0 { -whole } else { whole }
}

/// `round(x, 3)`.
pub fn round3(x: f64) -> f64 {
    let whole = thousandths(x);
    if whole == 0 { 0.0f64.copysign(x) } else { whole as f64 / 1000.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousandths_are_rounded_from_the_exact_value() {
        for (x, want) in [
            (0.0625, 62),
            (0.1875, 188),
            (1.0005, 1000),
            (2.0015, 2002),
            (-0.0625, -62),
            (12.0, 12000),
            (0.0004, 0),
            (1e-300, 0),
            (3601.23456, 3601235),
        ] {
            assert_eq!(thousandths(x), want, "{x}");
            assert_eq!(format!("{x:.3}").parse::<f64>().unwrap().abs(), (want as f64 / 1000.0).abs(), "{x}");
        }
        assert_eq!(round3(97.7569999), 97.757);
        assert!(round3(-0.0001).is_sign_negative());
    }

    #[test]
    fn percentiles_go_from_the_nearer_end() {
        let grey: Vec<u8> = (0..=10).collect();
        let levels = Levels::of(&grey);
        assert_eq!((levels.percentile(50.0), levels.percentile(100.0), levels.percentile(0.0)), (5.0, 10.0, 0.0));
        assert_eq!(levels.percentile(25.0), 2.5);
        assert_eq!((levels.median(), levels.min(), levels.max(), levels.from(8)), (5.0, 0, 10, 3));
        assert_eq!(percentile(&[3.0, 1.0, 2.0], 50.0), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert_eq!(median32(&[4.0, 1.0, 2.0, 3.0]), 2.5);
    }

    #[test]
    fn rows_and_places() {
        assert_eq!(stretches([true, true, false, true]), [(0, 2), (3, 4)]);
        assert_eq!(split(&[1, 2, 5, 9], 3).collect::<Vec<_>>(), [&[1, 2, 5][..], &[9]]);
        assert_eq!(argmax([1, 3, 3, 2]), 1);
        assert_eq!(places([false, true]), [1]);
    }
}
