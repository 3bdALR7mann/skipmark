//! The small grey pictures, all of them in one go over the big one.
//!
//! The filters of FFmpeg read the whole picture again for each shape, and for 4K video that takes longer than a graphics card needs to
//! decode it. This does the same arithmetic as `scale` with its bicubic filter on x86, rounding included, for the points without colours. It
//! is only trusted after it gave the same as the filters for pictures with something on them; anything unusual is left to them.
use crate::ffi::Plane;
use crate::picture::Shape;

/// Shapes this can make.
pub const SHAPES: [Shape; 3] = [Shape::Tiny, Shape::TinyBars, Shape::SmallBars];
/// So many pictures are compared for each shape, with at least so many different levels in them.
const PROOFS: u8 = 2;
const LEVELS: usize = 24;
/// The black of the bars.
const BLACK: u8 = 16;

/// For every point of the small line: the first point of the big one that counts, and the weights of all that do.
#[derive(Debug, PartialEq, Eq)]
struct Filter {
    size: usize,
    places: Vec<usize>,
    weights: Vec<i16>,
}

/// Sixteen weights, where a processor reads them fastest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(align(32))]
struct Sixteen([i16; 16]);

/// A filter in the form the quick loop needs: with weights of zero, so that their number is a multiple of sixteen, and with the last point
/// again, so that there are four at a time.
struct Across {
    /// How many times sixteen points count for each.
    size: usize,
    /// The first point that counts, and where its weights are.
    places: Vec<(usize, usize)>,
    /// Most points have the same ones, so these are the different ones only.
    weights: Vec<Sixteen>,
    /// The line has at least so many points.
    long: usize,
}

impl Across {
    /// long: points of the line.
    fn new(filter: &Filter, long: usize) -> Option<Across> {
        let size = filter.size.div_ceil(16);
        let last = long.checked_sub(size * 16)?;
        let (mut places, mut weights) = (Vec::new(), Vec::<Sixteen>::new());
        for (&place, from) in filter.places.iter().zip(filter.weights.chunks_exact(filter.size)) {
            let left = place.saturating_sub(last);
            let mut line = vec![Sixteen([0; 16]); size];
            from.iter().enumerate().for_each(|(k, &weight)| line[(left + k) / 16].0[(left + k) % 16] = weight);
            let known = weights.chunks_exact(size).position(|w| w == line);
            let at = known.map_or(weights.len(), |k| k * size);
            if known.is_none() {
                weights.extend(line);
            }
            places.push((place - left, at));
        }
        while places.len() % 4 != 0 {
            places.push(*places.last()?);
        }
        let fits = |&(place, at): &(usize, usize)| place + size * 16 <= long && at + size <= weights.len();
        places.iter().all(fits).then_some(Across { size, places, weights, long })
    }
}

/// `initFilter` of libswscale for the bicubic filter, if the line becomes shorter. align: the number of weights is a multiple of this.
/// one: the weights of a point make this together.
fn filter(from: usize, to: usize, align: usize, one: i64) -> Option<Filter> {
    const C: i64 = 10_066_329; // 0.6 in units of 1 / 2^24
    const UNIT: i64 = 1 << 24;
    let (long, short) = (from as i64, to as i64);
    if short < 1 || long < 8 {
        return None;
    }
    let step = ((long << 16) + (short >> 1)) / short;
    if step <= (1 << 16) + 10 {
        return None;
    }
    let fone = 1i64 << (54 - (long / short).ilog2().min(8));
    let wide = (1 + (4 * long + short - 1) / short).clamp(1, long - 2) as usize;
    let (mut places, mut all) = (Vec::with_capacity(to), Vec::with_capacity(to * wide));
    let mut middle = step - (1 << 16);
    for _ in 0..to {
        let first = (middle - (wide as i64 - 2) * (1 << 16)) / (1 << 17);
        places.push(first);
        for x in first..first + wide as i64 {
            let d = ((x * (1 << 17) - middle).abs() << 13) * short / long;
            let (dd, ddd) = if d < 1 << 31 { ((d * d) >> 30, (((d * d) >> 30) * d) >> 30) } else { (0, 0) };
            let weight = match d {
                0..0x4000_0000 => (12 * UNIT - 6 * C) * ddd + (-18 * UNIT + 6 * C) * dd + 6 * UNIT * (1 << 30),
                0x4000_0000..0x8000_0000 => -6 * C * ddd + 30 * C * dd - 48 * C * d + 24 * C * (1 << 30),
                _ => 0,
            };
            all.push(weight / ((1i64 << 54) / fone));
        }
        middle += 2 * step;
    }
    // What is next to nothing at both ends goes.
    let little = |sum: i64| sum as f64 <= 0.002 * fone as f64;
    let mut least = 0;
    for i in (0..to).rev() {
        let line = &mut all[i * wide..(i + 1) * wide];
        let mut sum = 0;
        for _ in 0..wide {
            sum += line[0].abs();
            if !little(sum) || (i + 1 < to && places[i] >= places[i + 1]) {
                break;
            }
            line.copy_within(1.., 0);
            line[wide - 1] = 0;
            places[i] += 1;
        }
        let (mut size, mut sum) = (wide, 0);
        for j in (1..wide).rev() {
            sum += line[j].abs();
            if !little(sum) {
                break;
            }
            size -= 1;
        }
        least = least.max(size);
    }
    let size = least.next_multiple_of(align);
    // Longer filters are done in two steps there.
    if size >= 256 || size > from {
        return None;
    }
    let mut weights = Vec::with_capacity(to * size);
    for (line, place) in all.chunks_exact(wide).zip(&mut places) {
        let mut line: Vec<i64> = (0..size).map(|j| line.get(j).copied().unwrap_or(0)).collect();
        // Points outside of the line count as the first or the last one.
        if *place < 0 {
            for j in 1..size {
                let left = (j as i64 + *place).max(0) as usize;
                let moved = std::mem::take(&mut line[j]);
                line[left] += moved;
            }
            *place = 0;
        }
        let over = *place + size as i64 - long;
        if over > 0 {
            let over = over as usize;
            let gone: i64 = line.drain(size - over..).sum();
            line.splice(0..0, std::iter::repeat_n(0, over));
            line[size - 1] += gone;
            *place -= over as i64;
        }
        let sum = ((line.iter().sum::<i64>() + one / 2) / one).max(1);
        let mut error = 0;
        for weight in line {
            let v = weight + error;
            let rounded = if v >= 0 { v + (sum >> 1) } else { v - (sum >> 1) } / sum;
            weights.push(rounded as i16);
            error = v - rounded * sum;
        }
    }
    Some(Filter { size, places: places.into_iter().map(|p| p as usize).collect(), weights })
}

/// How one shape is made.
struct Plan {
    /// Which of the filters across it uses.
    across: usize,
    down: Filter,
    width: usize,
    left: usize,
    top: usize,
}

/// Everything for one size of pictures.
struct Plans {
    size: (usize, usize),
    across: Vec<(usize, Across)>,
    shapes: [Option<Plan>; 3],
}

impl Plans {
    fn new(size: (usize, usize)) -> Plans {
        let mut plans = Plans { size, across: Vec::new(), shapes: [None, None, None] };
        for (k, shape) in SHAPES.into_iter().enumerate() {
            plans.shapes[k] = plans.plan(shape);
        }
        plans
    }

    fn plan(&mut self, shape: Shape) -> Option<Plan> {
        let (from, to) = (self.size, (shape.width(), shape.height()));
        let scaled = |a: usize, b: usize, c: usize| (2 * a * b + c) / (2 * c);
        let (width, height) = match shape {
            Shape::Tiny => to,
            _ => (to.0.min(scaled(to.1, from.0, from.1)), to.1.min(scaled(to.0, from.1, from.0))),
        };
        let down = filter(from.1, height, 2, 1 << 12)?;
        let across = match self.across.iter().position(|a| a.0 == width) {
            Some(k) => k,
            None => {
                self.across.push((width, Across::new(&filter(from.0, width, 4, 1 << 14)?, from.0)?));
                self.across.len() - 1
            }
        };
        Some(Plan { across, down, width, left: (to.0 - width) / 2, top: (to.1 - height) / 2 })
    }
}

/// Makes the grey shapes of the pictures of one decoder.
#[derive(Default)]
pub struct Greys {
    plans: Option<Plans>,
    /// The big picture made narrow, for each of the filters across.
    lines: Vec<Vec<i16>>,
    /// Points of a line that are not stored the way they are needed.
    line: Vec<i16>,
    /// So many pictures of each shape were the same as those of FFmpeg.
    proofs: [u8; 3],
    is_wrong: bool,
}

/// One picture for each of the shapes, as far as they were asked for.
pub type Made = [Option<Box<[u8]>>; 3];

impl Greys {
    /// shapes: their bits.
    pub fn make(&mut self, plane: &Plane<'_>, shapes: u8) -> Made {
        let mut made = Made::default();
        if self.is_wrong || shapes == 0 {
            return made;
        }
        let size = (plane.width, plane.height);
        if self.plans.as_ref().is_none_or(|p| p.size != size) {
            self.plans = Some(Plans::new(size));
            self.proofs = [0; 3];
        }
        let Some(plans) = &self.plans else { return made };
        let wanted = |k: usize| plans.shapes[k].as_ref().filter(|_| shapes & SHAPES[k].bit() != 0);
        self.lines.resize_with(plans.across.len(), Vec::new);
        let filters = plans.across.iter().map(|(_, filter)| filter).zip(&mut self.lines).enumerate();
        let mut filters: Vec<_> = filters.filter(|f| (0..3).any(|k| wanted(k).is_some_and(|p| p.across == f.0))).map(|f| f.1).collect();
        quick::across(plane, &mut filters, &mut self.line);
        for (k, to) in made.iter_mut().enumerate() {
            if let Some(plan) = wanted(k) {
                let shape = SHAPES[k];
                let mut picture = vec![BLACK; shape.size()].into_boxed_slice();
                let long = plans.across[plan.across].1.places.len();
                quick::down(&self.lines[plan.across], long, plan, plane.depth > 8, shape.width(), &mut picture);
                *to = Some(picture);
            }
        }
        made
    }

    /// Was this shape right often enough?
    pub fn is_proved(&self, shape: Shape) -> bool {
        self.proofs[shape as usize] >= PROOFS
    }

    /// own: made here. other: made by the filters of FFmpeg from the same picture.
    pub fn compare(&mut self, shape: Shape, own: &[u8], other: &[u8]) {
        if own != other {
            self.is_wrong = true;
            return;
        }
        let mut levels = [false; 256];
        other.iter().for_each(|&p| levels[usize::from(p)] = true);
        self.proofs[shape as usize] += u8::from(levels.iter().filter(|&&l| l).count() >= LEVELS);
    }

    /// It gave another picture than FFmpeg.
    pub fn is_wrong(&self) -> bool {
        self.is_wrong
    }
}

/// The two loops that take the time.
mod quick {
    use super::{Across, Plan};
    use crate::ffi::Plane;

    /// `ff_dither_8x8_128` of libswscale.
    const DITHER: [[u8; 8]; 8] = [
        [36, 68, 60, 92, 34, 66, 58, 90],
        [100, 4, 124, 28, 98, 2, 122, 26],
        [52, 84, 44, 76, 50, 82, 42, 74],
        [116, 20, 108, 12, 114, 18, 106, 10],
        [32, 64, 56, 88, 38, 70, 62, 94],
        [96, 0, 120, 24, 102, 6, 126, 30],
        [48, 80, 40, 72, 54, 86, 46, 78],
        [112, 16, 104, 8, 118, 22, 110, 14],
    ];

    /// Makes every line of the big picture as narrow as each of the filters says. line: room for one line.
    pub fn across(plane: &Plane<'_>, filters: &mut [(&Across, &mut Vec<i16>)], line: &mut Vec<i16>) {
        for (filter, to) in &mut *filters {
            assert!(filter.long <= plane.width);
            to.resize(filter.places.len() * plane.height, 0);
        }
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: this processor has these instructions.
            return unsafe { across_avx2(plane, filters, line) };
        }
        across_any(plane, filters, line, line_any);
    }

    #[inline(always)]
    fn across_any(
        plane: &Plane<'_>,
        filters: &mut [(&Across, &mut Vec<i16>)],
        line: &mut Vec<i16>,
        narrow: impl Fn(&[i16], &Across, i32, &mut [i16]),
    ) {
        for y in 0..plane.height {
            let points: &[i16] = match plane.line(y) {
                Ok(points) => points,
                Err(store) => {
                    line.resize(plane.width, 0);
                    store.copy(line);
                    line
                }
            };
            for (filter, to) in &mut *filters {
                let width = filter.places.len();
                narrow(points, filter, plane.depth as i32 - 1, &mut to[y * width..][..width]);
            }
        }
    }

    /// Video has black at 16 and white at 235, a grey picture at 0 and 255.
    const fn spread(point: i32) -> i16 {
        let point = if point < 30189 { point } else { 30189 };
        ((point * 19077 - 39_057_361) >> 14) as i16
    }

    fn line_any(points: &[i16], filter: &Across, shift: i32, to: &mut [i16]) {
        for (to, &(place, at)) in to.iter_mut().zip(&filter.places) {
            let points = points[place..][..filter.size * 16].iter();
            let weights = filter.weights[at..][..filter.size].iter().flat_map(|w| w.0);
            let sum: i32 = points.zip(weights).map(|(&p, w)| i32::from(p) * i32::from(w)).sum();
            *to = spread(sum >> shift);
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn across_avx2(plane: &Plane<'_>, filters: &mut [(&Across, &mut Vec<i16>)], line: &mut Vec<i16>) {
        macro_rules! narrow {
            ($($size:literal)*) => {
                |points, filter, shift, to| match filter.size {
                    // SAFETY: `Across::new` looked that the filter fits, and `across` that the line is long enough.
                    $($size => unsafe { line_avx2::<$size>(points, filter, shift, to) },)*
                    _ => line_any(points, filter, shift, to),
                }
            };
        }
        across_any(plane, filters, line, narrow!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16));
    }

    /// The same as `line_any`, four points at once.
    ///
    /// # Safety
    /// There are `filter.long` points, and `SIZE` is the size of the filter.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    // SAFETY: only `across_avx2` calls it, and says there why both are true.
    unsafe fn line_avx2<const SIZE: usize>(points: &[i16], filter: &Across, shift: i32, to: &mut [i16]) {
        use std::arch::x86_64::*;
        let shift = _mm_cvtsi32_si128(shift);
        let (most, times, less) = (_mm_set1_epi32(30189), _mm_set1_epi32(19077), _mm_set1_epi32(39_057_361));
        let (points, weights) = (points.as_ptr(), filter.weights.as_ptr().cast::<__m256i>());
        for (to, places) in to.as_chunks_mut::<4>().0.iter_mut().zip(filter.places.as_chunks::<4>().0) {
            let mut sums = [_mm256_setzero_si256(); 4];
            for j in 0..SIZE {
                for (sum, &(place, at)) in sums.iter_mut().zip(places) {
                    // SAFETY: from each place on there are `SIZE` times sixteen points.
                    let points = unsafe { _mm256_loadu_si256(points.add(place + 16 * j).cast()) };
                    // SAFETY: and as many weights, that begin where this instruction wants it.
                    let weights = unsafe { _mm256_load_si256(weights.add(at + j)) };
                    *sum = _mm256_add_epi32(*sum, _mm256_madd_epi16(points, weights));
                }
            }
            let two = _mm256_hadd_epi32(_mm256_hadd_epi32(sums[0], sums[1]), _mm256_hadd_epi32(sums[2], sums[3]));
            let sums = _mm_add_epi32(_mm256_castsi256_si128(two), _mm256_extracti128_si256::<1>(two));
            let narrow = _mm_min_epi32(_mm_sra_epi32(sums, shift), most);
            let narrow = _mm_srai_epi32::<14>(_mm_sub_epi32(_mm_mullo_epi32(narrow, times), less));
            // SAFETY: there is room for four numbers of two bytes.
            unsafe { _mm_storel_epi64(to.as_mut_ptr().cast(), _mm_packs_epi32(narrow, narrow)) };
        }
    }

    /// Makes the narrow picture as low as the filter says, and puts it into the middle of `to`. long: from one of its lines to the next.
    /// deep: the video has more than 8 bits. wide: the length of a line of the small picture.
    pub fn down(lines: &[i16], long: usize, plan: &Plan, deep: bool, wide: usize, to: &mut [u8]) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: this processor has these instructions.
            return unsafe { down_avx2(lines, long, plan, deep, wide, to) };
        }
        down_any(lines, long, plan, deep, wide, to);
    }

    /// The compiler finds the instructions itself.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn down_avx2(lines: &[i16], long: usize, plan: &Plan, deep: bool, wide: usize, to: &mut [u8]) {
        down_any(lines, long, plan, deep, wide, to);
    }

    #[inline(always)]
    fn down_any(lines: &[i16], long: usize, plan: &Plan, deep: bool, wide: usize, to: &mut [u8]) {
        let Plan { down, width, left, top, .. } = plan;
        let height = down.places.len();
        let (mut rough, mut exact) = ([0i16; 256], [0i32; 256]);
        let (rough, exact) = (&mut rough[..*width], &mut exact[..*width]);
        for (y, (&place, weights)) in down.places.iter().zip(down.weights.chunks_exact(down.size)).enumerate() {
            let dither = if deep { DITHER[y & 7] } else { [64; 8] };
            let rows = lines[place * long..].chunks_exact(long).zip(weights);
            let to = &mut to[(top + y) * wide + left..][..*width];
            if y + 2 < height {
                // Sixteen bits are enough for this way, but they lose a little with each line.
                let begin = (down.size as i16 - 1) * 8;
                rough.iter_mut().enumerate().for_each(|(x, s)| *s = (i16::from(dither[x & 7]) + begin) >> 4);
                for (row, &weight) in rows {
                    for (sum, &point) in rough.iter_mut().zip(row) {
                        *sum = sum.wrapping_add(((i32::from(point) * i32::from(weight)) >> 16) as i16);
                    }
                }
                to.iter_mut().zip(&*rough).for_each(|(to, &sum)| *to = (sum >> 3).clamp(0, 255) as u8);
            } else {
                // The last two lines are not made with those instructions.
                exact.iter_mut().enumerate().for_each(|(x, s)| *s = i32::from(dither[x & 7]) << 12);
                for (row, &weight) in rows {
                    for (sum, &point) in exact.iter_mut().zip(row) {
                        *sum = sum.wrapping_add(i32::from(point) * i32::from(weight));
                    }
                }
                to.iter_mut().zip(&*exact).for_each(|(to, &sum)| *to = (sum >> 19).clamp(0, 255) as u8);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_make_one_and_stay_inside() {
        for (from, to) in [(1920, 64), (1080, 36), (3840, 160), (2160, 90), (720, 48), (817, 27), (1916, 64), (132, 64), (90, 36)] {
            for (align, one) in [(4, 1 << 14), (2, 1 << 12)] {
                let f = filter(from, to, align, one).expect("it becomes smaller");
                assert_eq!((f.places.len(), f.weights.len(), f.size % align), (to, to * f.size, 0));
                assert!(f.places.iter().all(|p| p + f.size <= from) && f.places.is_sorted(), "{from} -> {to}");
                for weights in f.weights.chunks_exact(f.size) {
                    let sum: i64 = weights.iter().map(|&w| i64::from(w)).sum();
                    assert!((sum - one).abs() <= 1, "{from} -> {to}: {sum}");
                }
            }
        }
        assert_eq!(filter(64, 64, 4, 1 << 14), None);
        assert_eq!(filter(32, 64, 4, 1 << 14), None);
        assert_eq!(filter(8192, 64, 4, 1 << 14), None, "too long for one step");
    }

    #[test]
    fn shapes_have_the_sizes_ffmpeg_gives_them() {
        let sizes = |w, h| Plans::new((w, h)).shapes.map(|p| p.map(|p| (p.width, p.down.places.len(), p.left, p.top)));
        assert_eq!(sizes(1920, 1080), [Some((64, 36, 0, 0)), Some((64, 36, 0, 0)), Some((160, 90, 0, 0))]);
        assert_eq!(sizes(1920, 800), [Some((64, 36, 0, 0)), Some((64, 27, 0, 4)), Some((160, 67, 0, 11))]);
        assert_eq!(sizes(720, 576), [Some((64, 36, 0, 0)), Some((45, 36, 9, 0)), Some((113, 90, 23, 0))]);
        assert_eq!(sizes(100, 80), [Some((64, 36, 0, 0)), Some((45, 36, 9, 0)), None], "nothing is made bigger here");
    }
}
