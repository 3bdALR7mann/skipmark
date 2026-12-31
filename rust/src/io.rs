//! How files are read from the disk.
//!
//! A hard disk reads one place at a time: two readers at once make both slow. So every disk has one thread that reads for everybody, in
//! big blocks and long runs, and what is needed first comes first. Whoever goes through a file does it with a [`Stream`], for which
//! the next blocks are read before it needs them. Only a solid state disk inside this computer gets several threads.
use crate::crew;
use crate::skim::{self, Skim};
use crate::sys::{self, share};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Bytes read at once.
pub const BLOCK: u64 = 4 << 20;
/// So many blocks a disk reads for one reader before another one of the same importance gets its turn.
const RUN: usize = 8;
/// Blocks read ahead for somebody who listens to a long part of a file, and for somebody who looks at a short one.
const AHEAD: [u64; 2] = [12, 7];
/// With so many blocks in memory nothing is read ahead any more.
static FULL: LazyLock<usize> = LazyLock::new(|| share(64, 512 << 20) / BLOCK as usize);
/// Blocks that nobody asks for any more but that are kept: others often work on the same part of a film.
static KEEP: LazyLock<usize> = LazyLock::new(|| (*FULL / 4).min(16));
/// Threads for a disk that has no head to move.
const LANES: usize = 6;
/// A network drive that went away must not hold the engine forever.
const PATIENCE: Duration = Duration::from_secs(120);
/// So long a disk is asked again for what it cannot read: a cable has moved, or the network comes back. After that it is not done again
/// for this file.
const STUMBLE: Duration = Duration::from_millis(if cfg!(test) { 1000 } else { 4000 });

/// What is said about a file of which the disk could not read everything.
pub const UNREADABLE: &str = "a part of the file could not be read";

/// Bytes that came from disks, for the measurements.
pub static READ: AtomicU64 = AtomicU64::new(0);

/// A lock that stays usable when a thread died with it: what it protects is only ever replaced as a whole.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What goes first when several want the same disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    /// A detector waits for these pictures.
    Pictures,
    /// The sound of the end: the closing titles take longer than the opening.
    End,
    /// The sound of the beginning.
    Beginning,
    /// Nobody waits for it yet.
    Later,
}

struct Block {
    bytes: Vec<u8>,
    /// How many of them are there.
    size: usize,
    /// The disk could not read what comes after them.
    broken: Option<i32>,
}

/// A block of a file: the number of the file and that of the block.
type Name = (u64, u64);

/// Somebody who goes through a file.
struct Reader {
    id: u64,
    file: Arc<Blocks>,
    rank: Rank,
    /// The block it is at, and how many it has taken one after the other.
    at: u64,
    row: u64,
    /// It wants the blocks from `at` to here.
    goal: u64,
    /// Where it will probably stop.
    until: Option<u64>,
}

#[derive(Default)]
struct Desk {
    /// A disk without a head to move: it does not matter whether one reads long runs or not.
    quick: bool,
    readers: Vec<Reader>,
    /// None: on its way.
    blocks: HashMap<Name, Option<Arc<Block>>>,
    /// Those nobody asks for any more, the oldest first.
    old: VecDeque<Name>,
    /// Memory for the next blocks.
    spare: Vec<Vec<u8>>,
    /// What each thread reads, and since when.
    reading: Vec<Option<(Name, Instant)>>,
}

/// For whom a thread has read last, and how many blocks in a row.
type Place = Option<(u64, usize)>;

impl Desk {
    /// The first block a reader wants that is neither there nor on its way.
    fn missing(&self, reader: &Reader) -> Option<u64> {
        (reader.at..reader.goal).find(|&n| !self.blocks.contains_key(&(reader.file.id, n)))
    }

    /// What a disk reads next. The most important reader gets it until it has enough for a while, then the next one, and nobody is left
    /// after a block or two. So a hard disk goes through one file after the other, unless the work on one cannot keep up with it.
    fn next(&self, here: Place) -> Option<(u64, u64)> {
        let wants: Vec<_> = self.readers.iter().filter_map(|r| Some((r, self.missing(r)?))).collect();
        let pressing = wants.iter().filter(|(r, n)| *n == r.at).map(|(r, _)| r.rank).min();
        let full = self.blocks.len() >= *FULL;
        let turn = |&(r, n): &(&Reader, u64)| {
            let mine = here.filter(|h| h.0 == r.id);
            let place = if full && n > r.at {
                return None;
            } else if mine.is_some_and(|h| h.1 < RUN) && pressing.is_none_or(|p| r.rank <= p) {
                0
            } else if (n - r.at) * 2 <= r.goal - r.at {
                1
            } else if mine.is_some() {
                2
            } else {
                return None;
            };
            Some(((place, r.rank, r.id), n))
        };
        wants.iter().filter_map(turn).min().map(|((_, _, id), n)| (id, n))
    }

    /// A reader has come to this block.
    fn step(&mut self, id: u64, number: u64) {
        let Some(k) = self.readers.iter().position(|r| r.id == id) else { return };
        let r = &mut self.readers[k];
        let (file, before) = (r.file.id, r.at..r.goal);
        r.row = if number == r.at {
            r.row
        } else if number == r.at + 1 {
            r.row + 1
        } else {
            0
        };
        r.at = number;
        let most = AHEAD[usize::from(r.rank == Rank::Pictures)];
        // The way to a place in a file leads over its beginning and its end: only who goes on from a block to the next will go further.
        let slowly = (1 << r.row.min(8)) - 1;
        let ahead = match r.until {
            _ if r.row == 0 => 0,
            Some(until) if number < until => {
                if self.quick {
                    slowly.min(until - number)
                } else {
                    until - number
                }
            }
            Some(_) => 2,
            None => slowly,
        };
        r.goal = (number + 1 + ahead.min(most)).min(r.file.size.div_ceil(BLOCK));
        self.sort_out(file, before);
    }

    /// Blocks that somebody wanted: those nobody else wants grow old.
    fn sort_out(&mut self, file: u64, numbers: std::ops::Range<u64>) {
        for name in numbers.map(|n| (file, n)) {
            if self.blocks.get(&name).is_some_and(Option::is_some) && !self.wanted(name) {
                self.old.retain(|&o| o != name);
                self.old.push_back(name);
            }
        }
        while self.old.len() > *KEEP {
            if let Some(name) = self.old.pop_front().filter(|&n| !self.wanted(n)) {
                self.let_go(name);
            }
        }
    }

    /// A reader does not need any more blocks for now.
    fn enough(&mut self, id: u64) {
        let Some(k) = self.readers.iter().position(|r| r.id == id) else { return };
        let r = &mut self.readers[k];
        let (file, before) = (r.file.id, r.at..r.goal);
        (r.goal, r.row) = (r.at, 0);
        self.sort_out(file, before);
    }

    fn wanted(&self, (file, number): Name) -> bool {
        self.readers.iter().any(|r| r.file.id == file && (r.at..r.goal).contains(&number))
    }

    fn let_go(&mut self, name: Name) {
        if let Some(Some(block)) = self.blocks.remove(&name)
            && let Ok(block) = Arc::try_unwrap(block)
            && self.spare.len() < *KEEP
        {
            self.spare.push(block.bytes);
        }
    }

    /// The disk has not answered for so long that nobody should wait for this block any more.
    fn hopeless(&self, name: Name) -> bool {
        let mut late = self.reading.iter().map(|r| r.filter(|r| r.1.elapsed() > PATIENCE));
        late.clone().flatten().any(|r| r.0 == name) || late.all(|r| r.is_some())
    }
}

struct Disk {
    quick: bool,
    desk: Mutex<Desk>,
    /// There is something to read.
    work: Condvar,
    /// A block has come.
    news: Condvar,
}

impl Disk {
    /// The disk a file is on, with its threads.
    fn of(path: &Path) -> io::Result<Arc<Disk>> {
        static DISKS: Mutex<Vec<(String, Arc<Disk>)>> = Mutex::new(Vec::new());
        let drive = sys::drive(path);
        let mut disks = lock(&DISKS);
        if let Some(known) = disks.iter().find(|d| d.0 == drive.name) {
            return Ok(known.1.clone());
        }
        let threads = if drive.quick { LANES } else { 1 };
        let desk = Desk { quick: drive.quick, reading: vec![None; threads], ..Desk::default() };
        let disk = Arc::new(Disk { quick: drive.quick, desk: Mutex::new(desk), work: Condvar::new(), news: Condvar::new() });
        let own = disk.clone();
        crew::settle(threads, move |k| {
            let own = own.clone();
            std::thread::Builder::new().name(format!("disk {k}")).spawn(move || own.serve(k))
        })?;
        disks.push((drive.name, disk.clone()));
        Ok(disk)
    }

    fn serve(&self, me: usize) {
        let mut here: Place = None;
        let mut desk = lock(&self.desk);
        loop {
            let Some((id, number)) = desk.next(here) else {
                desk = self.work.wait(desk).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let Some(file) = desk.readers.iter().find(|r| r.id == id).map(|r| r.file.clone()) else { continue };
            here = Some((id, here.filter(|h| h.0 == id && h.1 < RUN).map_or(1, |h| h.1 + 1)));
            let name = (file.id, number);
            desk.blocks.insert(name, None);
            desk.reading[me] = Some((name, Instant::now()));
            let memory = desk.spare.pop().unwrap_or_default();
            drop(desk);
            let broken = || Block { bytes: Vec::new(), size: 0, broken: Some(5) };
            let block = sys::survive(|| file.load(number, memory)).unwrap_or_else(broken);
            sys::moved();
            desk = lock(&self.desk);
            desk.reading[me] = None;
            desk.blocks.insert(name, Some(Arc::new(block)));
            desk.sort_out(file.id, number..number + 1);
            self.news.notify_all();
        }
    }

    fn fetch(&self, reader: &Stream, number: u64) -> io::Result<Arc<Block>> {
        let name = (reader.file.id, number);
        let mut desk = lock(&self.desk);
        desk.step(reader.id, number);
        self.work.notify_all();
        loop {
            if let Some(Some(block)) = desk.blocks.get(&name) {
                return Ok(block.clone());
            }
            if desk.hopeless(name) {
                reader.file.late.store(true, Ordering::Relaxed);
                reader.file.spoil(u64::MAX / 2 + crate::io::number()); // no place of a file, and never the same: it can be over the next time
                return Err(io::ErrorKind::TimedOut.into());
            }
            desk = self.news.wait_timeout(desk, Duration::from_secs(1)).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// An open file, as blocks.
pub struct Blocks {
    id: u64,
    path: PathBuf,
    /// Closed while nobody reads.
    file: Mutex<Option<Arc<File>>>,
    size: u64,
    disk: Arc<Disk>,
    /// The disk has not answered in time.
    late: AtomicBool,
    /// One more than the first place that could not be read. For whoever wanted it the file ended there.
    faulty: AtomicU64,
    /// It was asked for again and again, in vain.
    lost: AtomicBool,
}

impl Blocks {
    pub fn open(path: &Path) -> io::Result<Arc<Blocks>> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let (id, disk, (late, faulty, lost)) = (number(), Disk::of(path)?, Default::default());
        Ok(Arc::new(Blocks { id, path: path.to_owned(), file: Mutex::new(Some(Arc::new(file))), size, disk, late, faulty, lost }))
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Has somebody waited in vain for this file? It is over with rest().
    pub fn is_late(&self) -> bool {
        self.late.load(Ordering::Relaxed)
    }

    /// Was there anything that could not be read? It is over with rest().
    pub fn is_faulty(&self) -> bool {
        self.bad_place().is_some()
    }

    pub fn bad_place(&self) -> Option<u64> {
        self.faulty.load(Ordering::Relaxed).checked_sub(1)
    }

    fn spoil(&self, place: u64) {
        _ = self.faulty.compare_exchange(0, place + 1, Ordering::Relaxed, Ordering::Relaxed);
    }

    /// A way through the file. `share`: the part of the file, from its beginning, after which it will probably stop.
    pub fn stream(self: &Arc<Self>, rank: Rank, share: Option<f64>) -> Stream {
        let id = number();
        // Films are not equally large everywhere.
        let until = share.map(|s| ((s.clamp(0.0, 1.0) * self.size as f64) as u64 / BLOCK) + 2);
        lock(&self.disk.desk).readers.push(Reader { id, file: self.clone(), rank, at: 0, row: 0, goal: 0, until });
        Stream { id, rank, file: self.clone(), now: None, skim: None }
    }

    /// Nobody will read for a while: closes the file. Was there anything that could not be read?
    pub fn rest(&self) -> bool {
        *lock(&self.file) = None;
        let mut desk = lock(&self.disk.desk);
        let names: Vec<Name> = desk.old.iter().copied().filter(|n| n.0 == self.id).collect();
        desk.old.retain(|n| n.0 != self.id);
        names.into_iter().for_each(|n| desk.let_go(n));
        if desk.readers.is_empty() {
            desk.spare.clear();
        }
        self.late.store(false, Ordering::Relaxed);
        self.lost.store(false, Ordering::Relaxed);
        self.faulty.swap(0, Ordering::Relaxed) > 0
    }

    fn file(&self) -> io::Result<Arc<File>> {
        let mut file = lock(&self.file);
        if let Some(open) = &*file {
            return Ok(open.clone());
        }
        Ok(file.insert(Arc::new(File::open(&self.path)?)).clone())
    }

    /// Reads a block. When the disk cannot read all of it, what comes before the bad place is still good.
    fn load(&self, number: u64, mut bytes: Vec<u8>) -> Block {
        let at = number * BLOCK;
        let want = self.size.saturating_sub(at).min(BLOCK) as usize;
        bytes.resize(BLOCK as usize, 0);
        let start = Instant::now();
        let (mut size, mut step, mut broken) = (0, want, None);
        while size < want {
            let end = want.min(size + step);
            match self.file().and_then(|f| read_file(&f, at + size as u64, &mut bytes[size..end])) {
                Ok(0) => break,
                Ok(n) => size += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) if step > SMALL => step = SMALL,
                Err(_) if start.elapsed() < STUMBLE && !self.lost.load(Ordering::Relaxed) => {
                    std::thread::sleep(STUMBLE / 16);
                    *lock(&self.file) = None; // it can be the open file that is of no use any more
                }
                Err(e) => {
                    self.lost.store(true, Ordering::Relaxed);
                    broken = Some(e.raw_os_error().unwrap_or(5));
                    break;
                }
            }
        }
        READ.fetch_add(size as u64, Ordering::Relaxed);
        Block { bytes, size, broken }
    }
}

/// Bytes read at once near a bad place of a disk.
const SMALL: usize = 1 << 16;

fn number() -> u64 {
    static NUMBER: AtomicU64 = AtomicU64::new(1);
    NUMBER.fetch_add(1, Ordering::Relaxed)
}

#[cfg(windows)]
pub fn read_file(file: &File, at: u64, to: &mut [u8]) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, to, at)
}

#[cfg(unix)]
pub fn read_file(file: &File, at: u64, to: &mut [u8]) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, to, at)
}

/// Goes through a file, from any place on.
pub struct Stream {
    id: u64,
    rank: Rank,
    file: Arc<Blocks>,
    now: Option<(u64, Arc<Block>)>,
    skim: Option<Skim>,
}

impl Stream {
    pub fn size(&self) -> u64 {
        self.file.size
    }

    /// From here on only one track of a Matroska file counts, and there may be zeros in place of the others: this is much quicker on
    /// some disks. packet: where a packet of it is. index: places of clusters, with their times. until: the time after which nothing is
    /// needed. duration: of the whole file. All times in microseconds.
    pub fn skim(&mut self, packet: u64, index: &[(u64, i64)], until: i64, duration: i64) {
        if !skim::is_wanted(self.file.disk.quick) {
            return;
        }
        let mut head = [0; 8];
        let there = self.read(packet, &mut head).unwrap_or(0);
        let Some((track, _)) = skim::number(&head[..there], 8, false) else { return };
        let rate = if duration > 0 { self.file.size as f64 * 1e6 / duration as f64 } else { 0.0 };
        self.skim = Skim::new((&self.file.path, self.file.size), self.rank, index, packet, track, until, rate);
        if self.skim.is_some() {
            self.now = None;
            lock(&self.file.disk.desk).enough(self.id);
        }
    }

    /// Reads at most `to.len()` bytes from `at` on. 0 means the end.
    pub fn read(&mut self, at: u64, to: &mut [u8]) -> io::Result<usize> {
        if at >= self.file.size || to.is_empty() {
            return Ok(0);
        }
        if let Some(skim) = &mut self.skim {
            match skim.read(at, to) {
                Some(n) => return Ok(n),
                None => self.skim = None,
            }
        }
        let (number, from) = (at / BLOCK, (at % BLOCK) as usize);
        if self.now.as_ref().is_none_or(|n| n.0 != number) {
            self.now = None;
            self.now = Some((number, self.file.disk.fetch(self, number)?));
        }
        let Some((_, block)) = &self.now else { return Ok(0) };
        let rest = &block.bytes[from.min(block.size)..block.size];
        if let Some(code) = block.broken.filter(|_| rest.is_empty()) {
            // What comes behind the bad place is not in the block, but it can be good.
            if from > block.size
                && let Ok(n) = self.file.file().and_then(|f| read_file(&f, at, to))
            {
                return Ok(n);
            }
            self.file.spoil(at);
            return Err(io::Error::from_raw_os_error(code));
        }
        let n = rest.len().min(to.len());
        to[..n].copy_from_slice(&rest[..n]);
        Ok(n)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.now = None;
        let mut desk = lock(&self.file.disk.desk);
        if let Some(k) = desk.readers.iter().position(|r| r.id == self.id) {
            let gone = desk.readers.remove(k);
            desk.sort_out(gone.file.id, gone.at..gone.goal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file whose bytes tell where they are.
    fn made(name: &str, size: u64) -> PathBuf {
        let path = std::env::temp_dir().join(format!("skipmark-{}-{name}", std::process::id()));
        std::fs::write(&path, (0..size).map(byte).collect::<Vec<u8>>()).unwrap();
        path
    }

    fn byte(at: u64) -> u8 {
        (at.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56) as u8
    }

    #[test]
    fn many_readers_get_the_right_bytes() {
        let path = made("bytes", 9 * BLOCK + 12345);
        let blocks = Blocks::open(&path).unwrap();
        std::thread::scope(|s| {
            for k in 0..12u64 {
                let blocks = &blocks;
                s.spawn(move || {
                    let rank = [Rank::Pictures, Rank::End, Rank::Beginning, Rank::Later][k as usize % 4];
                    let mut stream = blocks.stream(rank, (k % 3 > 0).then_some(k as f64 / 12.0));
                    let mut to = vec![0u8; 100_000 + k as usize * 7919];
                    let mut at = k * 3_456_789 % blocks.size();
                    for turn in 0..400 {
                        let n = stream.read(at, &mut to).unwrap();
                        assert!((0..n).step_by(97).all(|i| to[i] == byte(at + i as u64)), "reader {k} at {at}");
                        at = if n == 0 || turn % 40 == 39 { (at * 7 + 13) % blocks.size() } else { at + n as u64 };
                    }
                });
            }
        });
        let mut stream = blocks.stream(Rank::Pictures, None);
        let mut to = [0u8; 10];
        assert_eq!(stream.read(blocks.size() - 3, &mut to).unwrap(), 3);
        assert_eq!(stream.read(blocks.size(), &mut to).unwrap(), 0);
        assert_eq!(stream.read(u64::MAX, &mut to).unwrap(), 0);
        drop(stream);
        assert!(!blocks.rest());
        let mut stream = blocks.stream(Rank::End, None);
        assert_eq!(stream.read(5, &mut to).unwrap(), 10);
        assert_eq!(to[0], byte(5));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn an_empty_file_and_one_that_got_shorter() {
        let path = made("empty", 0);
        let mut stream = Blocks::open(&path).unwrap().stream(Rank::Pictures, None);
        assert_eq!(stream.read(0, &mut [0; 8]).unwrap(), 0);
        std::fs::remove_file(&path).unwrap();
        let path = made("shorter", 2 * BLOCK);
        let blocks = Blocks::open(&path).unwrap();
        blocks.rest();
        std::fs::write(&path, [1, 2, 3]).unwrap();
        let mut to = [0; 8];
        assert_eq!(blocks.stream(Rank::Pictures, None).read(0, &mut to).unwrap(), 3);
        assert_eq!(blocks.stream(Rank::Pictures, None).read(BLOCK, &mut to).unwrap(), 0);
        std::fs::remove_file(&path).unwrap();
        assert!(!blocks.rest());
        assert!(blocks.stream(Rank::Pictures, None).read(BLOCK + 1, &mut to).is_err());
        assert!(blocks.is_faulty() && blocks.rest(), "something could not be read");
        assert!(!blocks.is_faulty() && !blocks.rest() && !blocks.is_late());
    }

    #[test]
    fn a_bad_place_of_the_disk() {
        let path = made("bad", BLOCK + 9);
        let blocks = Blocks::open(&path).unwrap();
        let (mut stream, mut to) = (blocks.stream(Rank::Pictures, None), [0; 8]);
        stream.now = Some((0, Arc::new(Block { bytes: vec![7; BLOCK as usize], size: 1000, broken: Some(5) })));
        assert_eq!(stream.read(995, &mut to).unwrap(), 5);
        assert_eq!(stream.read(2000, &mut to).unwrap(), 8);
        assert_eq!((to[0], blocks.bad_place()), (byte(2000), None));
        assert!(stream.read(1000, &mut to).is_err());
        assert_eq!(stream.read(3000, &mut to).unwrap(), 8);
        assert_eq!((to[0], blocks.bad_place()), (byte(3000), Some(1000)));
        drop(stream);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_disk_that_comes_back() {
        let path = made("away", 2 * BLOCK);
        let (blocks, elsewhere) = (Blocks::open(&path).unwrap(), path.with_extension("elsewhere"));
        blocks.rest();
        std::fs::rename(&path, &elsewhere).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(STUMBLE / 4);
                std::fs::rename(&elsewhere, &path).unwrap();
            });
            let mut to = [0; 8];
            assert_eq!(blocks.stream(Rank::Pictures, None).read(BLOCK + 7, &mut to).unwrap(), 8);
            assert_eq!(to[0], byte(BLOCK + 7));
        });
        assert!(!blocks.rest());
        std::fs::remove_file(&path).unwrap();
    }

    /// Lets a disk work for readers that take a block whenever `quick` says so, and tells in which order it read.
    fn order(ranks: &[Rank], quick: impl Fn(usize) -> bool) -> Vec<(usize, u64)> {
        let path = made(&format!("order{}{}", ranks.len(), quick(1)), 40);
        let file = Blocks::open(&path).unwrap();
        let mut desk = Desk::default();
        for (k, &rank) in ranks.iter().enumerate() {
            let (late, faulty, lost) = Default::default();
            let (file, disk) = (Mutex::default(), file.disk.clone());
            let own = Blocks { id: k as u64, size: 30 * BLOCK, path: path.clone(), file, disk, late, faulty, lost };
            desk.readers.push(Reader { id: k as u64, file: Arc::new(own), rank, at: 0, row: 0, goal: 0, until: Some(30) });
            desk.step(k as u64, 0);
        }
        let (mut here, mut all) = (None, Vec::new());
        for time in 0.. {
            for k in 0..ranks.len() {
                let (at, id) = (desk.readers[k].at, k as u64);
                if desk.blocks.contains_key(&(id, at)) && at < 29 && (quick(k) || time % 3 == 0) {
                    desk.step(id, at + 1);
                }
            }
            let Some((id, number)) = desk.next(here) else {
                if all.len() == 30 * ranks.len() {
                    break;
                }
                continue;
            };
            here = Some((id, here.filter(|h: &(u64, usize)| h.0 == id && h.1 < RUN).map_or(1, |h| h.1 + 1)));
            desk.blocks.insert((id, number), Some(Arc::new(Block { bytes: Vec::new(), size: 0, broken: None })));
            all.push((id as usize, number));
        }
        std::fs::remove_file(&path).unwrap();
        all
    }

    #[test]
    fn a_disk_goes_through_one_file_after_the_other() {
        // Whoever uses the blocks as fast as they come keeps the disk.
        let all = order(&[Rank::Beginning, Rank::End, Rank::Pictures], |_| true);
        let jumps = all.windows(2).filter(|w| w[0].0 != w[1].0).count();
        assert_eq!(jumps, 2, "{all:?}");
        assert_eq!([all[0].0, all[30].0, all[60].0], [2, 1, 0]);
        // Slow ones share it, but in long runs.
        let all = order(&[Rank::Beginning, Rank::End, Rank::End], |_| false);
        let jumps = all.windows(2).filter(|w| w[0].0 != w[1].0).count();
        assert!(jumps <= 90 / 4, "{jumps} jumps: {all:?}");
        for k in 0..3 {
            let mine: Vec<u64> = all.iter().filter(|a| a.0 == k).map(|a| a.1).collect();
            assert!(mine.is_sorted() && mine.len() == 30);
        }
    }
}
