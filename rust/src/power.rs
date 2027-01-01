//! How much of this computer the work may take. The answers are the same every time, they only come later.
use crate::sys::{cores, ease, share};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// One of so many parts of the processor, of the memory, and of the time of a graphics card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    /// All that nobody else needs.
    Full = 1,
    Medium = 2,
    /// It is also done where it takes the least electricity.
    Low = 4,
}

/// What the work of this moment gets.
static PARTS: AtomicU32 = AtomicU32::new(Power::Full as u32);

impl Power {
    /// The names the plugins have for them. An older plugin does not ask for any.
    pub fn named(name: Option<&str>) -> Power {
        match name {
            Some("medium") => Power::Medium,
            Some("low") => Power::Low,
            _ => Power::Full,
        }
    }

    /// Counts for the whole program from now on: there is only one analysis at a time.
    pub fn begin(self) {
        if PARTS.swap(self as u32, Ordering::Relaxed) != self as u32 {
            ease(self == Power::Low);
        }
    }
}

fn parts() -> u32 {
    PARTS.load(Ordering::Relaxed)
}

/// So many threads may work at once.
pub fn threads() -> usize {
    (cores() / parts() as usize).max(1)
}

/// Nothing is held back.
pub fn is_full() -> bool {
    parts() == 1
}

/// So many threads FFmpeg takes for each window of a film that goes the long way: two of them are usually open at once. 0: as many as it
/// likes.
pub fn own_threads() -> i32 {
    if is_full() { 0 } else { (threads() / 2).clamp(1, 16) as i32 }
}

/// Bytes for one purpose: see [`share`].
pub fn room(part: usize, most: usize) -> usize {
    share(part, most) / parts() as usize
}

/// So many of the threads at a graphics card may work.
pub fn seats(all: usize) -> usize {
    all.div_ceil(parts() as usize)
}

/// A graphics card that has worked for so long is left to others for this time.
pub fn pause(worked: Duration) -> Duration {
    worked * (parts() - 1)
}

/// Something is given up when the whole computer does not finish it in this time. A part of it gets longer.
pub fn patience(whole: Duration) -> Duration {
    whole * parts()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_plugins_ask_for() {
        let all = [None, Some("full"), Some("medium"), Some("low"), Some("something new")].map(Power::named);
        assert_eq!(all, [Power::Full, Power::Full, Power::Medium, Power::Low, Power::Full]);
    }

    /// Other tests run at the same time: they get less for a moment, and nothing else changes for them.
    #[test]
    fn a_part_of_everything() {
        let shares = |power: Power| {
            power.begin();
            let times = [pause, patience].map(|f| f(Duration::from_secs(30)).as_secs());
            ([threads(), own_threads() as usize], room(4, 8 << 20), [3, 2].map(seats), times)
        };
        let all = [Power::Low, Power::Medium, Power::Full].map(shares);
        let [low, medium, full] = [4, 2, 1].map(|n| (cores() / n).max(1));
        let threads = [[low, (low / 2).clamp(1, 16)], [medium, (medium / 2).clamp(1, 16)], [full, 0]];
        let want = [(2 << 20, [1, 1], [90, 120]), (4 << 20, [2, 1], [30, 60]), (8 << 20, [3, 2], [0, 30])];
        assert_eq!(all.map(|a| (a.1, a.2, a.3)), want);
        assert_eq!(all.map(|a| a.0), threads);
    }
}
