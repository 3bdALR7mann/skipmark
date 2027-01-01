//! What the engine remembers on the disk: sound prints and answers, in the files the Python engine made. What it has found out stays good.
use crate::json::{self, Value};
use crate::paths::folder;
use crate::sha1::hex;
use crate::sys::{complaint, open_complaint, quoted};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Part of the name of an answer: raise it when results can change.
pub const VERSION: u32 = 49;

/// Size and time of a file. It changes whenever the file is replaced or still being written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    /// Billionths of a second since 1970.
    pub time: i128,
}

/// None = not there.
pub fn stamp(path: &str) -> Option<Stamp> {
    let about = fs::metadata(path).ok()?;
    Some(Stamp { size: size_of(&about), time: time_of(&about) })
}

#[cfg(windows)]
fn time_of(about: &fs::Metadata) -> i128 {
    (i128::from(std::os::windows::fs::MetadataExt::last_write_time(about)) - 116_444_736_000_000_000) * 100
}

#[cfg(unix)]
fn time_of(about: &fs::Metadata) -> i128 {
    use std::os::unix::fs::MetadataExt;
    i128::from(about.mtime()) * 1_000_000_000 + i128::from(about.mtime_nsec())
}

fn size_of(about: &fs::Metadata) -> u64 {
    if about.is_dir() && cfg!(windows) { 0 } else { about.len() }
}

/// A setting that is there and not empty.
fn setting(name: &str) -> Option<PathBuf> {
    env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The folder for the files of this program that belong to one user.
pub fn home() -> PathBuf {
    let user = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    setting("LOCALAPPDATA").unwrap_or_else(|| setting(user).unwrap_or_default().join(".cache")).join("skipmark")
}

#[derive(Clone, Debug)]
pub struct Cache {
    folder: PathBuf,
}

/// What the names of the answers for a video are made from: the files that are read for them, as they are now.
pub fn files(path: &str, near: &[String]) -> String {
    let mut text = String::new();
    // A neighbour that was replaced or finished downloading asks for a new answer.
    for file in std::iter::once(path).chain(near.iter().map(String::as_str)) {
        text += &format!("|{file}");
        if let Some(s) = stamp(file) {
            text += &format!("|{}|{}", s.size, s.time);
        }
    }
    text
}

impl Cache {
    pub fn open() -> Cache {
        Cache { folder: setting("SKIPMARK_CACHE").unwrap_or_else(|| home().join("cache")) }
    }

    pub fn at(folder: PathBuf) -> Cache {
        Cache { folder }
    }

    /// The file for an answer. part: "" = everything, "i" = only the opening, "c" = only the credits.
    pub fn answer_file(&self, files: &str, refine: bool, part: &str) -> PathBuf {
        self.file(VERSION, files, refine, part)
    }

    fn file(&self, version: u32, files: &str, refine: bool, part: &str) -> PathBuf {
        let name = format!("{version}{}{part}{files}", if refine { "r" } else { "" });
        self.folder.join(format!("result-{}.json", hex(name.as_bytes())))
    }

    /// Did this program, or one of the last versions before it, answer for these files? Then it has heard them, and that stays good.
    pub fn has_heard(&self, files: &str, refine: bool, part: &str) -> bool {
        (VERSION - 9..=VERSION).rev().any(|v| ["", part].iter().any(|part| self.file(v, files, refine, part).exists()))
    }

    /// The first of these answers that is there, unless somebody emptied it.
    pub fn answer(&self, files: &[&PathBuf]) -> Option<Value> {
        let read = |f: &&PathBuf| json::read(&fs::read_to_string(f).ok()?.replace("\r\n", "\n")).ok();
        files.iter().find_map(read).filter(Value::is_something)
    }

    /// Writes an answer, and takes away the older ones, which must not come back. If that is not possible, it says why.
    pub fn keep_answer(&self, answer: &Value, file: &Path, older: &[PathBuf]) -> Result<(), String> {
        let mut part = file.to_owned().into_os_string();
        part.push(format!(".{}.tmp", std::process::id()));
        let part = PathBuf::from(part);
        let text = if cfg!(windows) { answer.lines().replace('\n', "\r\n") } else { answer.lines() };
        let done = (|| {
            fs::create_dir_all(&self.folder).map_err(|e| complaint(&e, &self.folder.to_string_lossy()))?;
            fs::write(&part, text).map_err(|e| open_complaint(&e, &part.to_string_lossy()))?;
            fs::rename(&part, file).map_err(|e| format!("{} -> {}", complaint(&e, &part.to_string_lossy()), quoted(&file.to_string_lossy())))?;
            let mut older = older.iter().filter(|f| f.exists());
            older.try_for_each(|f| fs::remove_file(f).map_err(|e| complaint(&e, &f.to_string_lossy())))
        })();
        if done.is_err() {
            _ = fs::remove_file(&part);
        }
        done
    }

    fn sound_file(&self, path: &str, stamp: Stamp, start: i64, seconds: i64) -> PathBuf {
        let from = if start != 0 { format!("|{start}") } else { String::new() };
        self.folder.join(format!("{}.npy", hex(format!("{path}|{}|{}|{seconds}{from}", stamp.size, stamp.time).as_bytes())))
    }

    /// The sound print of a part of a file. `stamp` is that of the file.
    pub fn sound(&self, path: &str, stamp: Stamp, start: i64, seconds: i64) -> Option<Vec<u32>> {
        numbers(&fs::read(self.sound_file(path, stamp, start, seconds)).ok()?)
    }

    /// Keeps a sound print, unless the file was replaced while it was read: then it may be the sound of either one. A full disk or a
    /// locked folder makes the engine slower, but it still has an answer.
    pub fn keep_sound(&self, path: &str, stamp: Stamp, start: i64, seconds: i64, sound: &[u32]) {
        let file = self.sound_file(path, stamp, start, seconds);
        // A half-written file must never be read as a sound print.
        let mut part = file.clone().into_os_string();
        part.push(format!(".{}.npy", std::process::id()));
        let part = PathBuf::from(part);
        let done = fs::create_dir_all(&self.folder).and_then(|()| fs::write(&part, npy(sound)));
        if done.is_err() || self::stamp(path) != Some(stamp) || fs::rename(&part, &file).is_err() {
            _ = fs::remove_file(&part);
        }
    }
}

const MAGIC: &[u8] = b"\x93NUMPY\x01\x00";

/// The file `numpy.save` makes of these numbers.
fn npy(a: &[u32]) -> Vec<u8> {
    let shape = a.len().to_string();
    let head = format!("{{'descr': '<u4', 'fortran_order': False, 'shape': ({shape},), }}{}", " ".repeat(21usize.saturating_sub(shape.len())));
    let rest = 64 - (MAGIC.len() + 2 + head.len() + 1) % 64;
    let mut out = Vec::with_capacity(256 + a.len() * 4);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&((head.len() + 1 + rest) as u16).to_le_bytes());
    out.extend_from_slice(head.as_bytes());
    out.resize(out.len() + rest, b' ');
    out.push(b'\n');
    out.extend(a.iter().flat_map(|v| v.to_le_bytes()));
    out
}

/// The numbers of such a file; None when it is damaged or something else.
fn numbers(file: &[u8]) -> Option<Vec<u32>> {
    let rest = file.strip_prefix(MAGIC)?;
    let (length, rest) = rest.split_first_chunk::<2>()?;
    let (head, data) = rest.split_at_checked(usize::from(u16::from_le_bytes(*length)))?;
    let head = std::str::from_utf8(head).ok()?;
    let shape = head.strip_prefix("{'descr': '<u4', 'fortran_order': False, 'shape': (")?;
    let n: usize = shape.split_once(',')?.0.parse().ok()?;
    let data = data.get(..n.checked_mul(4)?)?;
    Some(data.as_chunks().0.iter().map(|c| u32::from_le_bytes(*c)).collect())
}

/// Is the folder of this file there? Then only the file is missing.
pub fn has_folder(path: &str) -> bool {
    fs::metadata(folder(path)).is_ok_and(|m| m.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_prints_have_the_form_of_numpy() {
        for n in [0, 1, 657, 100_000] {
            let a: Vec<u32> = (0..n).map(|k: u32| k.wrapping_mul(77777)).collect();
            let file = npy(&a);
            assert_eq!((file.len() - a.len() * 4) % 64, 0);
            assert_eq!(numbers(&file), Some(a));
            assert_eq!(numbers(&file[..file.len() - 1]), if n == 0 { None } else { None::<Vec<u32>> });
        }
        assert_eq!(npy(&[1])[..10], *b"\x93NUMPY\x01\x00\x76\x00");
        assert_eq!(numbers(b"something else"), None);
    }

    #[test]
    fn kept_and_found_again() {
        let folder = env::temp_dir().join(format!("skipmark-test-{}", std::process::id()));
        let cache = Cache::at(folder.join("cache"));
        let film = folder.join("a.mkv").to_string_lossy().into_owned();
        fs::create_dir_all(&folder).unwrap();
        fs::write(&film, "one").unwrap();
        let before = stamp(&film).unwrap();
        cache.keep_sound(&film, before, 0, 10, &[1, 2, 3]);
        assert_eq!(cache.sound(&film, before, 0, 10), Some(vec![1, 2, 3]));
        assert_eq!(cache.sound(&film, before, 5, 10), None);
        fs::write(&film, "another").unwrap();
        cache.keep_sound(&film, before, 5, 10, &[4]);
        assert_eq!(cache.sound(&film, before, 5, 10), None);
        let [all, first] = ["", "i"].map(|part| cache.answer_file(&files(&film, &[]), true, part));
        let answer = json::map([("file", film.as_str().into()), ("n", 0.5.into())]);
        cache.keep_answer(&answer, &first, &[]).unwrap();
        assert_eq!(cache.answer(&[&all, &first]), Some(answer.clone()));
        cache.keep_answer(&answer, &all, std::slice::from_ref(&first)).unwrap();
        assert!(!first.exists());
        assert_eq!(cache.answer(&[&all]), Some(answer.clone()));
        fs::write(&all, "{}").unwrap();
        assert_eq!(cache.answer(&[&all]), None);
        let why = Cache::at(PathBuf::from(&film)).keep_answer(&answer, &all, &[]).unwrap_err();
        assert!(why.ends_with(&quoted(&film)), "{why}");
        fs::remove_dir_all(&folder).unwrap();
    }
}
