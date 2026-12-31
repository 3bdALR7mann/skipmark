//! Which pictures `ffmpeg -ss S -t L -vf fps=F` puts out, worked out from their times alone.
//!
//! The rules of ffmpeg, in its order: the window (`trim`), the even pace (`fps`), and what is filled in at the beginning of a file with
//! an even pace (`-fps_mode cfr`). Knowing the answer in advance is what allows to decode nothing else.

/// A fraction, as FFmpeg writes times and speeds.
pub type Ratio = (i64, i64);

/// `a * from / to`, rounded to the nearest whole number and halves away from zero.
pub fn rescale(a: i64, from: Ratio, to: Ratio) -> i64 {
    let (n, d) = (i128::from(from.0) * i128::from(to.1), i128::from(from.1) * i128::from(to.0));
    let x = i128::from(a) * n;
    let half = d / 2;
    (if x < 0 { -((-x + half) / d) } else { (x + half) / d }).clamp(i64::MIN.into(), i64::MAX.into()) as i64
}

const MICRO: Ratio = (1, 1_000_000);

/// One window. Give it the times of all pictures in the order they are shown.
#[derive(Clone, Debug)]
pub struct Picker {
    shift: i64,
    from_zero: bool,
    length: Option<i64>,
    tb: Ratio,
    step: Ratio,
    fill: bool,
    first: Option<i64>,
    held: Option<i64>,
    next: i64,
    /// (time in the file, how often it is put out)
    pub picked: Vec<(i64, u32)>,
    pub done: bool,
}

impl Picker {
    /// `start`, `length`: microseconds. `zero`: where the file begins. `lone`: a file with one stream only.
    pub fn new(start: i64, length: Option<i64>, zero: i64, tb: Ratio, fps: Ratio, lone: bool) -> Picker {
        Picker {
            shift: rescale(-(start + zero), MICRO, tb),
            from_zero: true,
            length: length.map(|l| rescale(l, MICRO, tb)),
            tb,
            step: (fps.1, fps.0),
            fill: !lone,
            first: None,
            held: None,
            next: 0,
            picked: Vec::new(),
            done: false,
        }
    }

    /// The time in the file from which on pictures count.
    pub fn begin(&self) -> i64 {
        if self.from_zero { -self.shift } else { i64::MIN }
    }

    /// Where the window ends for certain, when its first picture is not known yet.
    pub fn end(&self) -> Option<i64> {
        self.length.map(|l| self.first.map_or(-self.shift, |f| f - self.shift) + l)
    }

    /// Can something that happens at this time in the file, right after the picture at `before`, reach the window? ffmpeg begins to
    /// decode some seconds before it, where it finds a key picture, and gives out the last pictures later than it reads them.
    pub fn reaches(&self, before: i64, time: i64) -> bool {
        let second = rescale(1, (1, 1), self.tb);
        time > self.begin().saturating_sub(60 * second) && self.end().is_none_or(|end| before < end + 2 * second)
    }

    pub fn push(&mut self, time: i64) {
        let at = time.saturating_add(self.shift);
        if self.done || (self.from_zero && at < 0) {
            return;
        }
        let first = *self.first.get_or_insert(at);
        if self.length.is_some_and(|l| at - first >= l) {
            return self.finish(at);
        }
        let out = rescale(at, self.tb, self.step);
        if self.held.is_none() {
            self.next = out;
        }
        self.write(out);
        self.held = Some(time);
    }

    /// The file is over; `at` is the end of its last picture, a time in the file.
    pub fn over(&mut self, at: i64) {
        if !self.done {
            self.finish(at.saturating_add(self.shift));
        }
    }

    fn finish(&mut self, at: i64) {
        self.write(rescale(at, self.tb, self.step));
        self.held = None;
        self.done = true;
    }

    /// The picture that was held is the right one for every place before `until`.
    fn write(&mut self, until: i64) {
        let Some(time) = self.held else { return };
        if until <= self.next {
            return;
        }
        let mut times = until.saturating_sub(self.next);
        if self.picked.is_empty() && self.fill {
            times = times.saturating_add(self.next.max(0));
        }
        self.next = until;
        self.picked.push((time, u32::try_from(times).unwrap_or(u32::MAX)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(start: f64, length: f64, fps: Ratio, lone: bool, times: &[i64]) -> Vec<(i64, u32)> {
        let mut p = Picker::new((start * 1e6) as i64, Some((length * 1e6) as i64), 0, (1, 1000), fps, lone);
        times.iter().for_each(|&t| p.push(t));
        p.over(times[times.len() - 1] + 42);
        p.picked
    }

    #[test]
    fn rounds_like_ffmpeg() {
        assert_eq!(rescale(1, (1, 2), (1, 1)), 1);
        assert_eq!(rescale(-1, (1, 2), (1, 1)), -1);
        assert_eq!(rescale(41, (1, 1000), (1, 12)), 0);
        assert_eq!(rescale(42, (1, 1000), (1, 12)), 1);
    }

    #[test]
    fn takes_every_second_picture() {
        let times: Vec<i64> = (0..240).map(|k| k * 1001 / 24).collect();
        let got = run(0.0, 4.0, (12, 1), false, &times);
        assert_eq!(got.len(), 48);
        assert!(got.iter().all(|g| g.1 == 1));
    }

    #[test]
    fn repeats_when_pictures_are_rare() {
        assert_eq!(run(0.0, 3.0, (2, 1), false, &[0, 1000, 2000, 3000]), [(0, 2), (1000, 2), (2000, 2)]);
    }

    #[test]
    fn fills_the_beginning_unless_alone() {
        assert_eq!(run(0.0, 9.0, (1, 1), false, &[3000, 4000])[0], (3000, 4));
        assert_eq!(run(0.0, 9.0, (1, 1), true, &[3000, 4000])[0], (3000, 1));
    }
}
