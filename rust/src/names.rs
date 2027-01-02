//! What the names of files say: the show, the season and the episode. And which files belong to the same season.
use crate::letters::{self, digit, is_word};
use crate::paths::{extension, folder, is_video, join, name, stem};
use crate::sys::complaint;
use std::fs;

/// How many neighbours an episode is compared with.
const NEIGHBOURS: usize = 7;

/// Season and episode. Season 0 = not written anywhere.
pub type Key = (u32, u32);

fn is_gap(c: char) -> bool {
    matches!(c, ' ' | '.' | '_' | '-')
}

/// Letters that have no digits and lines among them: the words in front of a number must not be the end of another word.
fn is_letter(c: char) -> bool {
    is_word(c) && digit(c).is_none()
}

/// The same letter, big or small. These four become small letters of the Latin alphabet, or count as them.
fn small(c: char) -> char {
    match c {
        'İ' | 'ı' => 'i',
        'ſ' => 's',
        '\u{212a}' => 'k',
        _ => c.to_ascii_lowercase(),
    }
}

/// A name, letter by letter.
struct Letters(Vec<char>);

impl Letters {
    fn new(text: &str) -> Letters {
        Letters(text.chars().collect())
    }

    fn at(&self, k: usize) -> Option<char> {
        self.0.get(k).copied()
    }

    fn gaps(&self, mut k: usize) -> usize {
        while self.at(k).is_some_and(is_gap) {
            k += 1;
        }
        k
    }

    /// The number that begins here, when it has at least `least` and at most `most` digits. And the place after it.
    fn number(&self, k: usize, least: usize, most: usize) -> Option<(u32, usize)> {
        let digits = self.0[k.min(self.0.len())..].iter().map_while(|&c| digit(c));
        let n = digits.clone().take(most + 1).count();
        (least..=most).contains(&n).then(|| (digits.fold(0, |v, d| v * 10 + d), k + n))
    }

    /// The place after one of the words, when it begins here and no letter is in front of it.
    fn word(&self, k: usize, words: &[&str]) -> Option<usize> {
        if k > 0 && self.at(k - 1).is_some_and(is_letter) {
            return None;
        }
        let fits = |w: &&&str| w.chars().enumerate().all(|(n, c)| self.at(k + n).is_some_and(|x| small(x) == c));
        words.iter().find(fits).map(|w| k + w.chars().count())
    }

    /// "S01E02" or "1x02": where it begins, the season and the episode.
    fn episode(&self) -> Option<(usize, Key)> {
        let long = |k: usize| {
            matches!(self.at(k)?, 'S' | 's').then_some(())?;
            let (season, end) = self.number(k + 1, 1, 2)?;
            let e = self.gaps(end);
            matches!(self.at(e)?, 'E' | 'e').then_some(())?;
            Some((season, self.number(e + 1, 1, 4)?.0))
        };
        let short = |k: usize| {
            if k > 0 && digit(self.at(k - 1)?).is_some() {
                return None;
            }
            let (season, x) = self.number(k, 1, 2)?;
            (self.at(x)? == 'x').then_some(())?;
            Some((season, self.number(x + 1, 2, 4)?.0))
        };
        (0..self.0.len()).find_map(|k| Some((k, long(k).or_else(|| short(k))?)))
    }

    /// "E01", "Ep 01", "Episode 1": no season in the name, so it comes from the folder ("Season 01", "S1").
    /// Resolutions (1080p/720p/1080i) and separated years (WALL-E.2008, Episode.2023) are excluded.
    /// The Arabic word is often written with a plain "ه" at its end.
    fn episode_only(&self) -> Option<(usize, u32)> {
        let mut k = 0;
        while k < self.0.len() {
            let found = self.word(k, &["episode", "ep", "e", "الحلقة", "حلقة", "الحلقه", "حلقه"]).and_then(|end| {
                let begin = self.gaps(end);
                let (n, end) = self.number(begin, 1, 4)?;
                Some((n, self.at(begin - 1).is_some_and(is_gap), end))
            });
            let size = |end: usize| {
                let latin = |c: char| c.is_ascii_alphabetic() || matches!(c, 'İ' | 'ı' | 'ſ' | '\u{212a}');
                self.at(end).is_some_and(|c| matches!(small(c), 'p' | 'i')) && !self.at(end + 1).is_some_and(latin)
            };
            match found {
                // Not a number of an episode at all: look on behind the first letter.
                Some((_, _, end)) if size(end) => k += 1,
                Some((n, true, end)) if (1900..=2099).contains(&n) => k = end,
                Some((n, _, _)) => return Some((k, n)),
                None => k += 1,
            }
        }
        None
    }

    /// The number of the season at the end of the name of a folder.
    fn season(&self) -> Option<u32> {
        let n = self.0.len();
        (0..n).find_map(|k| {
            let (season, end) = self.number(self.gaps(self.word(k, &["season", "s", "الموسم", "موسم"])?), 1, 2)?;
            (end == n || (end + 1 == n && self.0[end] == '\n')).then_some(season)
        })
    }
}

pub fn episode_key(path: &str) -> Option<Key> {
    let letters = Letters::new(stem(path));
    if let Some((_, key)) = letters.episode() {
        return Some(key);
    }
    let (_, episode) = letters.episode_only()?;
    Some((Letters::new(name(folder(path))).season().unwrap_or(0), episode))
}

/// The part of the file name before the episode number, for comparing two files.
pub fn show_title(path: &str) -> String {
    let letters = Letters::new(stem(path));
    let at = letters.episode().map(|e| e.0).or_else(|| letters.episode_only().map(|e| e.0)).unwrap_or(letters.0.len());
    let mut title = String::new();
    for word in letters.0[..at].split(|&c| !is_word(c)).filter(|w| !w.is_empty()) {
        if !title.is_empty() {
            title.push(' ');
        }
        title.extend(word);
    }
    title.to_lowercase()
}

/// A number written with so many digits and nothing else.
fn whole_number(word: &str, count: std::ops::RangeInclusive<usize>) -> Option<u32> {
    let digits: Option<Vec<u32>> = word.chars().map(digit).collect();
    digits.filter(|d| count.contains(&d.len())).map(|d| d.into_iter().fold(0, |v, d| v * 10 + d))
}

/// "1080p", "720i", "4k".
fn is_resolution(word: &str) -> bool {
    matches!(word, "4k" | "8k") || word.strip_suffix(['p', 'i']).is_some_and(|w| whole_number(w, 3..=4).is_some())
}

/// The title without year and resolution at its end, and the year. A show may be called "1923".
pub fn plain_title(title: &str) -> (String, Option<u32>) {
    let (mut words, mut year) = (letters::words(title), None);
    while words.len() > 1 {
        let last = words[words.len() - 1];
        match whole_number(last, 4..=4).filter(|y| year.is_none() && (1900..=2099).contains(y)) {
            Some(y) => year = Some(y),
            None if !is_resolution(last) => break,
            None => {}
        }
        words.pop();
    }
    (words.join(" "), year)
}

/// One file for each number of an episode, in the order they were found: that order decides between two that are equally far away.
#[derive(Clone, Debug, Default, PartialEq)]
struct Season(Vec<(u32, String)>);

impl Season {
    fn has(&self, number: u32) -> bool {
        self.0.iter().any(|e| e.0 == number)
    }

    fn add(&mut self, number: u32, file: String) {
        if !self.has(number) {
            self.0.push((number, file));
        }
    }

    /// What `{**self, **other}` is in Python: the files of `other` win, the places of `self` stay.
    fn with(mut self, other: Season) -> Season {
        for (number, file) in other.0 {
            match self.0.iter_mut().find(|e| e.0 == number) {
                Some(place) => place.1 = file,
                None => self.0.push((number, file)),
            }
        }
        self
    }
}

/// The names in a folder, sorted.
fn list(folder: &str) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(if folder.is_empty() { "." } else { folder })? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort_unstable();
    Ok(names)
}

/// Looks for the neighbours of one episode.
struct Search<'a> {
    me: Key,
    folder: &'a str,
    trouble: &'a mut Vec<String>,
}

impl Search<'_> {
    /// own: the number of this episode too.
    fn scan(&mut self, folders: &[String], own: bool, fits: &mut dyn FnMut(&str) -> bool) -> Season {
        let mut best = Season::default();
        for d in folders {
            let names = match list(d) {
                Ok(names) => names,
                Err(e) => {
                    if d == self.folder {
                        self.trouble.push(cut(&format!("the folder could not be read: {}", complaint(&e, d)), 160));
                    }
                    continue;
                }
            };
            for name in names.iter().filter(|n| is_video(n)) {
                let path = join(d, name);
                if let Some((season, number)) = episode_key(&path)
                    && season == self.me.0
                    && (own || number != self.me.1)
                    && fits(&show_title(name))
                {
                    best.add(number, path);
                }
            }
        }
        best
    }

    fn here(&mut self, own: bool, fits: &mut dyn FnMut(&str) -> bool) -> Season {
        self.scan(&[self.folder.to_owned()], own, fits)
    }

    /// The files whose names go on where this one ends, or the other way round. years: of the files with this name.
    /// Nothing when it can be several shows: a number comes twice, there is more than one year, or two names go on in different ways.
    fn longer_names(&mut self, name: &str, years: &[u32], taken: &[u32]) -> Season {
        let (mut names, mut years): (Vec<String>, Vec<u32>) = (Vec::new(), years.to_vec());
        let mut related = |other: &str| -> Option<String> {
            let (theirs, when) = plain_title(other);
            let goes_on = |long: &str, short: &str| long.strip_prefix(short).is_some_and(|rest| rest.starts_with(' '));
            if theirs == name || theirs.is_empty() || !(goes_on(&theirs, name) || goes_on(name, &theirs)) {
                return None;
            }
            if !names.contains(&theirs) {
                names.push(theirs.clone());
            }
            if let Some(y) = when.filter(|y| !years.contains(y)) {
                years.push(y);
            }
            Some(theirs)
        };
        self.here(true, &mut |other| related(other).is_some());
        let mut chain = names.clone();
        chain.sort_by_key(|n| n.chars().count());
        if years.len() > 1 || !chain.windows(2).all(|w| w[1].strip_prefix(w[0].as_str()).is_some_and(|rest| rest.starts_with(' '))) {
            return Season::default();
        }
        let mut found = Season::default();
        for one in &chain {
            let part = self.here(true, &mut |other| {
                let (theirs, _) = plain_title(other);
                theirs == *one
            });
            if part.0.iter().any(|e| taken.contains(&e.0) || found.has(e.0)) {
                return Season::default();
            }
            found = found.with(part);
        }
        found
    }
}

/// The first so many letters.
pub fn cut(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

/// Closest episodes of the same season, one file per episode: same folder, else sibling folders (one per episode).
/// path: the whole one. trouble: gets a note when the folder cannot be read.
pub fn neighbours(path: &str, trouble: &mut Vec<String>) -> Vec<String> {
    let Some(me) = episode_key(path) else { return Vec::new() };
    let folder = folder(path);
    let mut search = Search { me, folder, trouble };
    let mine = show_title(path); // several shows in one folder: take this one, "Dark" without "Dark Matter"
    let (name_, year) = plain_title(&mine);
    // "Ep01.mkv" says nothing about the show.
    let same = |other: &str| mine.is_empty() || other.is_empty() || plain_title(other) == (name_.clone(), year);
    let mut years: Vec<u32> = Vec::new(); // of all the files with this name
    let mut best = search.here(false, &mut |other| same(other));
    best = best.with(search.here(false, &mut |other| other == mine));
    // One of the two has no year: "Show" and "Show 1999".
    let alike = search.here(true, &mut |other| {
        let theirs = plain_title(other);
        if let Some(y) = theirs.1.filter(|y| theirs.0 == name_ && *y != 0 && !years.contains(y)) {
            years.push(y);
        }
        !same(other) && theirs.0 == name_ && (year.is_none() || theirs.1.is_none())
    });
    // The same number twice, or "Show 1999" and "Show 2003": several shows, and nobody knows whose the file without a year is.
    let several = years.len() > 1 || alike.has(me.1) || alike.0.iter().any(|e| best.has(e.0));
    if !several {
        best = alike.with(best);
        // The folder is one season: "Harbor S05E01" belongs to "Harbor P D S05E02".
        if !mine.is_empty() && Letters::new(name(folder)).season().is_some() {
            if let Some(y) = year.filter(|y| !years.contains(y)) {
                years.push(y);
            }
            let taken: Vec<u32> = std::iter::once(me.1).chain(best.0.iter().map(|e| e.0)).collect();
            best = search.longer_names(&name_, &years, &taken).with(best);
        }
    }
    if best.0.len() < 2
        && let Ok(names) = list(folder)
    {
        let titles: Vec<String> = names.iter().filter(|n| is_video(n)).map(|n| show_title(n)).collect();
        let mut once = titles.clone();
        once.sort_unstable();
        once.dedup();
        // No title comes twice: the words before the number name the episode, not the show.
        if once.len() == titles.len() && !several {
            best = search.here(false, &mut |_| true);
        }
        let up = crate::paths::folder(folder);
        // Only when this folder holds a single episode, so unrelated shows are never mixed in.
        if best.0.len() < 2 && up != folder && titles.len() <= 2 {
            if mine.is_empty() {
                return Vec::new(); // "Ep01.mkv" says nothing about the show
            }
            if let Some(mut subs) = folders_in(up) {
                subs.sort_unstable();
                subs.truncate(200);
                subs.insert(0, up.to_owned());
                best = search.scan(&subs, false, &mut |other| other == mine);
            }
        }
    }
    best.0.sort_by_key(|e| e.0.abs_diff(me.1));
    best.0.into_iter().take(NEIGHBOURS).map(|e| e.1).collect()
}

fn folders_in(up: &str) -> Option<Vec<String>> {
    let mut all = Vec::new();
    for entry in fs::read_dir(up).ok()? {
        let entry = entry.ok()?;
        // Links to folders count too.
        if entry.file_type().is_ok_and(|t| t.is_dir()) || fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()) {
            all.push(join(up, &entry.file_name().to_string_lossy()));
        }
    }
    Some(all)
}

/// The path of the file next to this one with another extension.
pub fn beside(path: &str, new: &str) -> String {
    format!("{}{new}", extension(path).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_episodes() {
        for (path, key) in [
            ("Show.S01E02.mkv", Some((1, 2))),
            ("show s1 - e12 x.mkv", Some((1, 12))),
            ("Show 3x07.mkv", Some((3, 7))),
            ("Show.S01E12345.mkv", None),
            ("Show S123E01.mkv", Some((0, 1))),
            ("Season 02/Ep 05.mkv", Some((2, 5))),
            ("الموسم 3/الحلقة ٠٧.mkv", Some((3, 7))),
            ("الموسم 3/الحلقه ٠٧.mkv", Some((3, 7))),
            ("مسلسل حلقه 12.mkv", Some((0, 12))),
            ("WALL-E.2008.mkv", None),
            ("Movie.E1080p.mkv", None),
            ("Tape 5.mkv", None),
            ("x/E05.E2010.mkv", Some((0, 5))),
        ] {
            assert_eq!(episode_key(path), key, "{path}");
        }
    }

    #[test]
    fn titles_of_shows() {
        assert_eq!(show_title("The.Show_(2010).S01E01.mkv"), "the show 2010");
        assert_eq!(show_title("مسلسل رُكن الحلقة 3.mkv"), "مسلسل ر كن");
        assert_eq!(show_title("مسلسل رُكن الحلقه 3.mkv"), "مسلسل ر كن");
        assert_eq!(plain_title("the show 2010 1080p"), ("the show".into(), Some(2010)));
        assert_eq!(plain_title("1923"), ("1923".into(), None));
        assert_eq!(plain_title("show 1999 2001"), ("show 1999".into(), Some(2001)));
    }
}
