//! The sound of a film without its pictures.
//!
//! In a Matroska file every packet says how long it is, so whoever wants only the sound can go from one packet to the next and leave
//! out the pictures, which are nearly all of the file. On a disk without moving parts that takes a fraction of the time. FFmpeg does
//! not notice it: in place of the packets it throws away unopened it gets zeros. The way through the file is cut at places the index
//! knows, and many threads go through one section each. Where a file is not built as expected, all of it is read from there on.
use crate::crew;
use crate::io::{READ, Rank, lock, read_file};
use crate::sys::survive;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Bytes read where a packet begins: a packet of sound and the beginning of the next picture are often in them.
const LOOK: u64 = 4096;
const PAGE: u64 = 4096;
/// Such a disk needs many questions at once to be quick.
const THREADS: usize = 32;
/// Sections that are gone through before FFmpeg comes to them.
const AHEAD: usize = 24;
/// Where the index does not say how to go on, a section is at least so long.
const LONG: u64 = 16 << 20;
/// Files with fewer bytes for a second are read faster than searched.
const WORTH: f64 = 500_000.0;
/// Nobody waits longer than this for a section.
const PATIENCE: Duration = Duration::from_secs(120);

/// For tests. 0: where it is quicker, 1: always, 2: never.
pub static WHEN: AtomicU8 = AtomicU8::new(0);

const CLUSTER: u32 = 0x1f43_b675;
const GROUP: u32 = 0xa0;
const VOID: u32 = 0xec;
const CHECKSUM: u32 = 0xbf;

/// A number as Matroska writes it, and its length in bytes. id: with the bits that tell the length.
pub fn number(bytes: &[u8], most: usize, id: bool) -> Option<(u64, usize)> {
    let first = *bytes.first()?;
    let n = first.leading_zeros() as usize + 1;
    if n > most {
        return None;
    }
    let whole = bytes.get(..n)?.iter().fold(0u64, |v, &b| v << 8 | u64::from(b));
    let ones = (1u64 << (7 * n)) - 1;
    // All ones: nobody knew the length when it was written.
    if id { Some((whole, n)) } else { Some((whole & ones, n)).filter(|v| v.0 != ones) }
}

/// A part of the file, in which only what counts is there.
#[derive(Default)]
struct Section {
    /// Pieces of the file one after the other: where each one is in the file, and where it begins in `bytes`.
    pieces: Vec<(u64, usize)>,
    bytes: Vec<u8>,
}

impl Section {
    /// The bytes from `at` on, with zeros where nothing was read.
    fn give(&self, at: u64, to: &mut [u8]) {
        to.fill(0);
        let end = at + to.len() as u64;
        let first = self.pieces.partition_point(|p| p.0 <= at).saturating_sub(1);
        for (k, &(from, start)) in self.pieces.iter().enumerate().skip(first).take_while(|(_, p)| p.0 < end) {
            let stop = self.pieces.get(k + 1).map_or(self.bytes.len(), |p| p.1);
            let (low, high) = (from.max(at), (from + (stop - start) as u64).min(end));
            if low < high {
                let own = start + (low - from) as usize;
                let n = (high - low) as usize;
                to[(low - at) as usize..][..n].copy_from_slice(&self.bytes[own..own + n]);
            }
        }
    }
}

/// Goes from packet to packet. None everywhere: this is not what FFmpeg would go through without a complaint.
struct Way<'a> {
    file: &'a File,
    sound: u64,
    /// A packet FFmpeg has found here.
    known: u64,
    found: bool,
    section: Section,
}

impl Way<'_> {
    /// The bytes at this place: `n` of them, or fewer at the end of the file. Only forwards.
    fn see(&mut self, at: u64, n: u64) -> Option<&[u8]> {
        let Section { pieces, bytes } = &mut self.section;
        let end = pieces.last().map_or(0, |p| p.0 + (bytes.len() - p.1) as u64);
        if pieces.is_empty() || at + n > end {
            let goal = (at + n.max(LOOK)).next_multiple_of(PAGE);
            let from = if pieces.is_empty() || at > end { at / PAGE * PAGE } else { end };
            if from != end || pieces.is_empty() {
                pieces.push((from, bytes.len()));
            }
            let (mut size, want) = (bytes.len(), bytes.len() + (goal - from) as usize);
            let base = size;
            bytes.resize(want, 0);
            while size < want {
                match read_file(self.file, from + (size - base) as u64, &mut bytes[size..]) {
                    Ok(0) => break,
                    Ok(n) => size += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return None,
                }
            }
            bytes.truncate(size);
        }
        let &(from, start) = pieces.last()?;
        let begin = start + usize::try_from(at.checked_sub(from)?).ok()?;
        bytes.get(begin..bytes.len().min(begin + n as usize))
    }

    /// What it is, where its content begins, and where it ends.
    fn element(&mut self, at: u64, end: u64) -> Option<(u32, u64, u64)> {
        let bytes = self.see(at, 12)?;
        let (id, n) = number(bytes, 4, true)?;
        let (size, m) = number(&bytes[n..], 8, false)?;
        let body = at + (n + m) as u64;
        Some((id as u32, body, body.checked_add(size).filter(|&e| e <= end)?))
    }

    /// Through the clusters from here to `to`, or as far as is good for one section. The place after them, and whether there are more.
    fn clusters(&mut self, from: u64, to: Option<u64>, size: u64) -> Option<(u64, bool)> {
        let mut at = from;
        while to.map_or(at - from < LONG, |to| at < to) {
            let (id, body, end) = match self.element(at, size) {
                None if to.is_none() && at == size => return Some((at, false)),
                other => other?,
            };
            match id {
                CLUSTER => self.children(body, end, false)?,
                VOID => {}
                _ if to.is_none() && at > from => return Some((at, false)),
                _ => return None,
            }
            at = end;
        }
        to.is_none_or(|to| at == to).then_some((at, true))
    }

    /// Everything in a cluster or a group.
    fn children(&mut self, mut at: u64, end: u64, group: bool) -> Option<()> {
        while at < end {
            let (id, body, next) = self.element(at, end)?;
            let (size, n) = (next - body, next - at);
            match (group, id) {
                (_, VOID | CHECKSUM) => {}
                // The time of the cluster, its place, and how long the one before was. The length of a packet, those it needs, what
                // is to be cut off, and how important it is.
                (false, 0xe7 | 0xa7 | 0xab) | (true, 0x9b | 0xfb | 0x75a2 | 0xfa) if size <= 8 => self.whole(at, n)?,
                (true, 0x75a1) if size < LONG => self.whole(at, n)?,
                (false, 0xa3) | (true, 0xa1) if (4..1 << 28).contains(&size) => {
                    let track = number(self.see(body, 8)?, 8, false)?.0;
                    self.found |= body == self.known;
                    if track == self.sound {
                        self.whole(at, n)?;
                    }
                }
                (false, GROUP) => self.children(body, next, true)?,
                _ => return None,
            }
            at = next;
        }
        Some(())
    }

    fn whole(&mut self, at: u64, n: u64) -> Option<()> {
        (self.see(at, n)?.len() as u64 == n).then_some(())
    }
}

#[cfg(windows)]
fn open(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_RANDOM_ACCESS: nothing beyond what is asked for.
    File::options().read(true).custom_flags(0x1000_0000).open(path)
}

#[cfg(unix)]
fn open(path: &Path) -> io::Result<File> {
    File::open(path)
}

#[derive(Default)]
struct State {
    /// Where the sections begin. Each one ends where the next one begins, and how far the last one goes is only known when somebody has
    /// been through it.
    places: Vec<u64>,
    /// The last place is where the packets end.
    whole: bool,
    /// None: this one cannot be skimmed.
    ready: HashMap<usize, Option<Arc<Section>>>,
    /// The first one nobody works on.
    next: usize,
    /// They are wanted up to here.
    goal: usize,
}

/// One way through one file, for the threads.
struct Plan {
    path: PathBuf,
    size: u64,
    sound: u64,
    /// Where a packet of it is.
    known: u64,
    rank: Rank,
    /// So many sections will be needed, probably.
    sure: usize,
    state: Mutex<State>,
    news: Condvar,
    /// Windows answers only one question at a time for each open file.
    files: Mutex<Vec<File>>,
    gone: AtomicBool,
}

type Task = (Arc<Plan>, usize);

/// The threads of all plans. What comes first is the rank, and then who asked first.
struct Crew {
    tasks: Mutex<BTreeMap<(Rank, u64), Task>>,
    work: Condvar,
}

static CREW: Crew = Crew { tasks: Mutex::new(BTreeMap::new()), work: Condvar::new() };

impl Crew {
    /// Is there anybody?
    fn is_there() -> bool {
        static THERE: Mutex<bool> = Mutex::new(false);
        let begin = |k| std::thread::Builder::new().name(format!("skim {k}")).spawn(|| CREW.serve());
        let mut there = lock(&THERE);
        *there = *there || crew::settle(THREADS, begin).is_ok();
        *there
    }

    fn serve(&self) {
        loop {
            let mut tasks = lock(&self.tasks);
            let (plan, number) = loop {
                match tasks.pop_first() {
                    Some((_, task)) => break task,
                    None => tasks = self.work.wait(tasks).unwrap_or_else(PoisonError::into_inner),
                }
            };
            drop(tasks);
            if !plan.gone.load(Ordering::Relaxed) {
                Plan::go(&plan, number);
            }
        }
    }
}

impl Plan {
    /// Gives the sections that are wanted now to the threads.
    fn order(self: &Arc<Self>, state: &mut State) {
        static TURN: AtomicU64 = AtomicU64::new(0);
        while state.next < state.goal.min(state.places.len() - usize::from(state.whole)) {
            lock(&CREW.tasks).insert((self.rank, TURN.fetch_add(1, Ordering::Relaxed)), (self.clone(), state.next));
            CREW.work.notify_one();
            state.next += 1;
        }
    }

    /// Goes through one section.
    fn go(self: &Arc<Self>, number: usize) {
        let state = lock(&self.state);
        let (from, to) = (state.places[number], state.places.get(number + 1).copied());
        drop(state);
        let went = survive(|| {
            let used = lock(&self.files).pop();
            let file = used.or_else(|| open(&self.path).ok())?;
            let mut way = Way { file: &file, sound: self.sound, known: self.known, found: number > 0, section: Section::default() };
            let end = way.clusters(from, to, self.size).filter(|_| way.found);
            let section = way.section;
            READ.fetch_add(section.bytes.len() as u64, Ordering::Relaxed);
            lock(&self.files).push(file);
            Some((section, end?))
        });
        let mut state = lock(&self.state);
        let went = went.flatten().map(|(section, (end, more))| {
            if to.is_none() {
                state.places.push(end);
                state.whole = !more;
            }
            Arc::new(section)
        });
        state.ready.insert(number, went);
        self.order(&mut state);
        drop(state);
        self.news.notify_all();
    }
}

pub fn is_wanted(is_quicker: bool) -> bool {
    match WHEN.load(Ordering::Relaxed) {
        0 => is_quicker,
        when => when == 1,
    }
}

/// Reads a file from some place on, with zeros for all packets but those of one track.
pub struct Skim {
    plan: Arc<Plan>,
    /// The section it is in, and where that one begins and ends.
    now: Option<(usize, u64, u64, Arc<Section>)>,
    /// It only goes forwards.
    at: u64,
}

impl Skim {
    /// index: places of clusters with their times in microseconds. packet: where a packet of the sound is, its track number `sound`.
    /// until: the time after which nothing will be read, probably. rate: bytes for a second.
    pub fn new((path, size): (&Path, u64), rank: Rank, index: &[(u64, i64)], packet: u64, sound: u64, until: i64, rate: f64) -> Option<Skim> {
        if !is_wanted(rate >= WORTH) || !Crew::is_there() {
            return None;
        }
        let mut index = index.to_vec();
        index.sort_unstable();
        index.dedup_by_key(|e| e.0);
        let first = index.partition_point(|e| e.0 <= packet).checked_sub(1)?;
        index.drain(..first);
        // Behind the last place nobody knows the times.
        let sure = index.iter().position(|e| e.1 >= until).unwrap_or(usize::MAX);
        let state = Mutex::new(State { places: index.iter().map(|e| e.0).collect(), ..State::default() });
        let (news, files, gone) = (Condvar::new(), Mutex::default(), AtomicBool::default());
        let plan = Arc::new(Plan { path: path.to_owned(), size, sound, known: packet, rank, sure, state, news, files, gone });
        let skim = Skim { plan, now: None, at: 0 };
        skim.want(&mut lock(&skim.plan.state), 0);
        Some(skim)
    }

    /// Somebody is at this section.
    fn want(&self, state: &mut State, number: usize) {
        state.goal = state.goal.max((number + AHEAD).min(self.plan.sure).max(number + 1));
        self.plan.order(state);
    }

    /// Fills `to` with the bytes from `at` on, and tells how many there were. None: all has to be read from here on.
    pub fn read(&mut self, at: u64, to: &mut [u8]) -> Option<usize> {
        if at < self.at {
            // FFmpeg is looking for something.
            return None;
        }
        if self.now.as_ref().is_none_or(|n| at >= n.2) {
            self.now = Some(self.section(at)?);
        }
        let (_, _, end, section) = self.now.as_ref().filter(|n| at >= n.1)?;
        let n = to.len().min((end - at) as usize);
        section.give(at, &mut to[..n]);
        self.at = at + n as u64;
        Some(n)
    }

    /// Waits for the section with this place.
    fn section(&self, at: u64) -> Option<(usize, u64, u64, Arc<Section>)> {
        let begun = Instant::now();
        let mut state = lock(&self.plan.state);
        let mut number = self.now.as_ref().map_or(0, |n| n.0);
        loop {
            // All sections before have to be good too: only then FFmpeg is where this one expects it.
            let done = state.ready.get(&number).cloned();
            let end = state.places.get(number + 1).copied();
            match (done, end) {
                (Some(None), _) => return None,
                (Some(Some(section)), Some(end)) if at < end => return Some((number, state.places[number], end, section)),
                (Some(Some(_)), Some(_)) => {
                    state.ready.insert(number, Some(Arc::default())); // nobody comes back to it
                    number += 1;
                    if number + 1 == state.places.len() && state.whole {
                        return None;
                    }
                    self.want(&mut state, number);
                }
                _ if begun.elapsed() > PATIENCE => return None,
                _ => state = self.plan.news.wait_timeout(state, Duration::from_secs(1)).unwrap_or_else(PoisonError::into_inner).0,
            }
        }
    }
}

impl Drop for Skim {
    fn drop(&mut self) {
        self.plan.gone.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers that look random.
    struct Dice(u64);

    impl Dice {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            (self.0 >> 33) % below
        }

        fn bytes(&mut self, n: u64) -> Vec<u8> {
            (0..n).map(|_| self.next(255) as u8 + 1).collect()
        }
    }

    fn element(id: u32, content: &[u8]) -> Vec<u8> {
        let mut all: Vec<u8> = id.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
        all.extend((content.len() as u64 | 1 << 56).to_be_bytes());
        all.extend(content);
        all
    }

    struct Film {
        path: PathBuf,
        bytes: Vec<u8>,
        /// Where the clusters are, with their times.
        index: Vec<(u64, i64)>,
        /// Those bytes that may be missing.
        others: Vec<bool>,
        /// A packet of the sound in each cluster.
        packets: Vec<u64>,
        /// So many bytes were not there.
        missing: std::cell::Cell<usize>,
    }

    /// Clusters with pictures (track 1), sound (track 2) and more sound (track 300) between other things.
    fn film(name: &str, clusters: usize) -> Film {
        let mut dice = Dice(clusters as u64);
        let mut film = Film {
            path: std::env::temp_dir().join(format!("skipmark-skim-{}-{name}", std::process::id())),
            bytes: dice.bytes(700),
            index: Vec::new(),
            others: vec![false; 700],
            packets: Vec::new(),
            missing: Default::default(),
        };
        for k in 0..clusters {
            let (mut inside, mut others) = (element(0xe7, &[k as u8]), vec![false; 10]);
            let (mut packet, begin) = (0, film.bytes.len() as u64);
            for turn in 0..40 {
                let track: &[u8] = [&[0x81][..], &[0x82], &[0x41, 0x2c]][if turn == 7 { 1 } else { dice.next(3) as usize }];
                let size = if track[0] == 0x81 { 30_000 } else { 3_000 };
                let content = [track, &dice.bytes(size + 3)].concat();
                let (block, extra) = if turn % 5 == 0 {
                    let rest = [element(0x9b, &[40]), element(0x75a1, &dice.bytes(100)), element(VOID, &[0; 9])].concat();
                    (element(GROUP, &[element(0xa1, &content), rest.clone()].concat()), rest.len())
                } else {
                    (element(0xa3, &content), 0)
                };
                let head = block.len() - extra - content.len();
                if track[0] == 0x82 {
                    packet = begin + 12 + (inside.len() + head) as u64;
                }
                others.extend((0..block.len()).map(|n| track[0] != 0x82 && n >= head + 8 && n < block.len() - extra));
                inside.extend(block);
            }
            film.index.push((begin, k as i64 * 1_000_000));
            film.packets.push(packet);
            film.bytes.extend(element(CLUSTER, &inside));
            film.others.extend([false; 12].into_iter().chain(others));
        }
        let tags = element(0x1254_c367, &dice.bytes(5000));
        film.others.extend(vec![false; tags.len()]);
        film.bytes.extend(tags);
        std::fs::write(&film.path, &film.bytes).unwrap();
        film
    }

    impl Film {
        fn skim(&self, index: &[(u64, i64)], packet: u64) -> Skim {
            Skim::new((&self.path, self.bytes.len() as u64), Rank::End, index, packet, 2, 12_000_000, 1e9).unwrap()
        }

        /// Reads on from `at`, and tells where that ends.
        fn go(&self, skim: &mut Skim, mut at: u64) -> u64 {
            let mut dice = Dice(at);
            loop {
                let mut to = vec![7; dice.next(150_000) as usize + 1];
                let Some(n) = skim.read(at, &mut to) else { return at };
                assert!(n > 0);
                let place = at as usize;
                let gone: Vec<usize> = (0..n).filter(|&k| to[k] != self.bytes[place + k]).collect();
                assert_eq!(gone.iter().find(|&&k| to[k] != 0 || !self.others[place + k]), None, "from {at}");
                self.missing.update(|m| m + gone.len());
                at += n as u64;
            }
        }
    }

    #[test]
    fn everything_but_the_other_packets_is_there() {
        let film = film("whole", 60);
        let end = film.bytes.len() as u64 - 5012;
        // From the middle, with a complete index.
        let mut skim = film.skim(&film.index, film.packets[20]);
        assert_eq!(film.go(&mut skim, film.packets[20] + 5000), end);
        assert!(film.missing.get() > film.bytes.len() / 3, "{} of {}", film.missing.get(), film.bytes.len());
        // With holes in the index, and with nothing in it but the first place: the end of a section is found on the way.
        let some: Vec<_> = film.index.iter().copied().step_by(7).collect();
        assert_eq!(film.go(&mut film.skim(&some, film.packets[0]), film.packets[0] + 1), end);
        assert_eq!(film.go(&mut film.skim(&film.index[..1], film.packets[0]), film.packets[0]), end);
        // Nobody goes back, and nobody begins at a place where there is no packet.
        let mut skim = film.skim(&film.index, film.packets[3]);
        let mut to = [0; 100];
        assert_eq!(skim.read(film.packets[4], &mut to), Some(100));
        assert_eq!(skim.read(film.packets[4] + 50, &mut to), None);
        assert_eq!(film.skim(&film.index, film.packets[3] + 1).read(film.packets[4], &mut to), None);
        std::fs::remove_file(&film.path).unwrap();
    }

    #[test]
    fn nothing_is_left_out_after_a_damage() {
        let mut film = film("damaged", 30);
        let damage = film.index[17].0 + 40_000;
        film.bytes[damage as usize..][..60_000].fill(0);
        std::fs::write(&film.path, &film.bytes).unwrap();
        assert_eq!(film.go(&mut film.skim(&film.index, film.packets[2]), film.packets[2]), film.index[17].0);
        let some: Vec<_> = film.index.iter().copied().step_by(4).collect();
        assert_eq!(film.go(&mut film.skim(&some, film.packets[2]), film.packets[2]), film.index[16].0);
        // A file that is cut off.
        film.bytes.truncate(film.index[25].0 as usize + 100_000);
        std::fs::write(&film.path, &film.bytes).unwrap();
        assert_eq!(film.go(&mut film.skim(&film.index[18..], film.packets[19]), film.packets[19]), film.index[25].0);
        std::fs::remove_file(&film.path).unwrap();
    }
}
