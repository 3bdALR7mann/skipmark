//! The threads that decode. One set for the whole program, however many episodes are worked on.
//!
//! Decoders hold the pictures others are made of, and for 4K video that is a lot: all of them together, those at work and those that wait
//! for the next task of their film, get a part of the memory of this computer and no more.
use crate::cards::{self, CARDS, Fit, Seat};
use crate::crew;
use crate::ffi::Decoder;
use crate::io::lock;
use crate::power::{self, room};
use crate::sys::{cores, survive};
use std::cmp::Reverse;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, LazyLock, Mutex, Once, PoisonError};
use std::time::Duration;

/// Who does a task.
pub enum Hand<'a> {
    /// The processor, with so many threads: more than one when there are fewer tasks than threads. The place is for the decoder: one for
    /// this film and so many threads may be there, and the one that is left there waits for the next task.
    Threads(usize, &'a mut Option<Decoder>),
    Card(&'a mut Seat),
}

type Work = Box<dyn FnOnce(Hand<'_>) + Send>;

/// What has to be known of a task to give it to somebody.
pub struct Order {
    /// Whose it is.
    pub owner: u64,
    /// These come first, otherwise it goes by the order in which they came.
    pub urgent: bool,
    /// Bytes of one picture.
    pub picture: usize,
    /// So many packets. None: the work brings a decoder of its own.
    pub length: Option<usize>,
    /// What graphics cards are for its film. Nothing: only the processor can do it.
    pub fit: Option<Arc<Fit>>,
}

impl Order {
    /// With how many threads it is done best while there are so many tasks, and the bytes it needs for that.
    fn wants(&self, size: usize, memory: usize, tasks: usize) -> (usize, usize) {
        // Every thread works on one picture and has another one ready.
        let need = |threads: usize| self.picture * (HELD + 2 * threads);
        let most = THREADS.min(size);
        let threads = match self.length {
            None => OWN_THREADS,
            Some(n) if n < WORTH => 1,
            // The fewest with which no thread is idle. There may not be room for as many decoders as there are tasks.
            Some(_) => (1..most).find(|&t| t * tasks.min(memory / need(t).max(1)) >= size).unwrap_or(most),
        };
        (threads, need(threads))
    }
}

struct Task {
    work: Work,
    order: Order,
}

/// Its place in the queue.
type Name = (Reverse<bool>, u64);

/// A decoder that waits for the next task of its film.
struct Idle {
    owner: u64,
    threads: usize,
    need: usize,
    decoder: Decoder,
}

/// A task for the processor.
struct Turn {
    task: Task,
    threads: usize,
    need: usize,
    /// So many of the threads do what a card could have done too: all or none.
    beside: usize,
    decoder: Option<Decoder>,
    /// There is no room for these any more. To give back their memory takes a while: not while others wait for the queue.
    gone: Vec<Idle>,
}

#[derive(Default)]
struct Queue {
    tasks: BTreeMap<Name, Task>,
    number: u64,
    /// What the processor has at the moment, and the bytes that needs.
    running: usize,
    used: usize,
    /// Its threads that do what a card could have done too.
    beside: usize,
    /// The oldest first, and the bytes they hold.
    idle: VecDeque<Idle>,
    kept: usize,
    /// Nobody works on anything: no decoder has to wait.
    resting: bool,
    /// So many threads each card has at the moment.
    open: [usize; CARDS],
}

struct Pool {
    queue: Mutex<Queue>,
    wake: Condvar,
    /// For the threads of the cards.
    wake_cards: Condvar,
    size: usize,
}

/// More threads than this do not make one decoder faster.
const THREADS: usize = 8;
/// So many threads FFmpeg takes when it may choose.
const OWN_THREADS: usize = 16;
/// Shorter stretches than this are not worth more than one thread.
const WORTH: usize = 24;
/// So many pictures a decoder holds because others are made of them.
const HELD: usize = 5;
/// After this time without work the cards are given back.
const IDLE: Duration = Duration::from_secs(15);

static POOL: LazyLock<Pool> = LazyLock::new(|| Pool { queue: Mutex::default(), wake: Condvar::new(), wake_cards: Condvar::new(), size: cores() });

/// Bytes for all decoders of the processor.
fn memory() -> usize {
    room(12, 2 << 30)
}

/// Starts the threads, unless they are there. It is good to have them before somebody waits for them.
pub fn prepare() {
    static ONCE: Once = Once::new();
    let begin = |k| std::thread::Builder::new().name(format!("decode {k}")).spawn(|| POOL.serve());
    ONCE.call_once(|| crew::settle(POOL.size, begin).expect("a thread can be started"));
}

/// Has `work` done by one of the threads.
pub fn submit(order: Order, work: impl FnOnce(Hand<'_>) + Send + 'static) {
    static CARDS_TOO: Once = Once::new();
    prepare();
    let for_cards = order.fit.is_some();
    if for_cards {
        // It takes a while to find them. The processor begins without them.
        CARDS_TOO.call_once(|| _ = crew::start(cards::start));
    }
    lock(&POOL.queue).add(Task { work: Box::new(work), order });
    POOL.wake.notify_one();
    if for_cards {
        POOL.wake_cards.notify_all();
    }
}

/// Somebody waits for the work of this owner now.
pub fn hurry(owner: u64) {
    lock(&POOL.queue).hurry(owner);
}

/// It has changed what a card may take.
pub fn look_again() {
    drop(lock(&POOL.queue));
    POOL.wake_cards.notify_all();
    POOL.wake.notify_all();
}

/// Nobody works on anything for now: gives back the memory of the decoders.
pub fn rest() {
    let mut queue = lock(&POOL.queue);
    (queue.resting, queue.kept) = (true, 0);
    let gone = std::mem::take(&mut queue.idle);
    drop(queue);
    drop(gone);
}

/// The life of a thread at a card.
pub fn sit(seat: Seat) {
    POOL.sit(seat);
}

impl Queue {
    fn add(&mut self, task: Task) {
        self.number += 1;
        self.resting = false;
        self.tasks.insert((Reverse(task.order.urgent), self.number), task);
    }

    fn hurry(&mut self, owner: u64) {
        let names: Vec<_> = self.tasks.range((Reverse(false), 0)..).filter(|(_, t)| t.order.owner == owner).map(|(name, _)| *name).collect();
        for name in names {
            if let Some(task) = self.tasks.remove(&name) {
                self.tasks.insert((Reverse(true), name.1), task);
            }
        }
    }

    /// Can a card do it too?
    fn is_helped(&self, task: &Task) -> bool {
        task.order.fit.as_ref().is_some_and(|fit| fit.is_helped(&self.open))
    }

    /// The next task for the processor that there is memory for. One can always run. size: so many threads may work at once.
    ///
    /// Where cards help it does fewer tasks at once with more threads each: then it is as fast with one as a card, and nobody has to wait
    /// for the last task because a single thread has it.
    fn take(&mut self, size: usize, memory: usize) -> Option<Turn> {
        if self.running >= size {
            return None;
        }
        let all = self.running + self.tasks.len();
        let fits = |(name, task): (&Name, &Task)| {
            let is_helped = self.is_helped(task);
            let (threads, need) = task.order.wants(size, memory, if is_helped { 1 } else { all });
            let beside = if is_helped { threads } else { 0 };
            let is_room = self.running == 0 || self.used + need <= memory;
            let is_free = beside == 0 || self.beside + beside <= size;
            (is_room && is_free).then_some((*name, threads, need, beside))
        };
        let (name, threads, need, beside) = self.tasks.iter().find_map(fits)?;
        let task = self.tasks.remove(&name)?;
        let same = |i: &Idle| (i.owner, i.threads) == (task.order.owner, threads);
        let known = self.idle.iter().rposition(same).and_then(|k| self.idle.remove(k));
        self.kept -= known.as_ref().map_or(0, |i| i.need);
        self.running += 1;
        self.used += need;
        self.beside += beside;
        Some(Turn { task, threads, need, beside, decoder: known.map(|i| i.decoder), gone: self.make_room(memory) })
    }

    /// Takes away decoders that wait until the others have enough memory.
    fn make_room(&mut self, memory: usize) -> Vec<Idle> {
        let mut gone = Vec::new();
        while self.used + self.kept > memory
            && let Some(oldest) = self.idle.pop_front()
        {
            self.kept -= oldest.need;
            gone.push(oldest);
        }
        gone
    }

    /// Such a task is done, and this is the decoder it leaves. Gives back those there is no room for.
    fn done(&mut self, left: Option<Idle>, need: usize, beside: usize, memory: usize) -> Vec<Idle> {
        self.running -= 1;
        self.used -= need;
        self.beside -= beside;
        if self.resting {
            return left.into_iter().collect();
        }
        self.kept += left.as_ref().map_or(0, |i| i.need);
        self.idle.extend(left);
        self.make_room(memory)
    }

    /// The next task for a card. One of the film it has a decoder for is better than the first of all.
    fn find_for(&self, seat: &Seat) -> Option<Name> {
        const LOOK: usize = 16;
        let fits = |t: &Task| t.order.fit.as_ref().zip(t.order.length).is_some_and(|(fit, n)| fit.lets(seat.card, n));
        let mut fitting = self.tasks.iter().filter(|(_, t)| fits(t)).take(LOOK).map(|(name, t)| (*name, t.order.owner)).peekable();
        let first = fitting.peek()?.0;
        let same = fitting.find(|(name, owner)| name.0 == first.0 && seat.film() == Some(*owner));
        Some(same.map_or(first, |s| s.0))
    }
}

impl Pool {
    fn serve(&self) {
        let mut queue = lock(&self.queue);
        loop {
            let Some(turn) = queue.take(power::threads(), memory()) else {
                queue = self.wake.wait(queue).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            drop(queue);
            let Turn { task, threads, need, beside, mut decoder, gone } = turn;
            drop(gone);
            let owner = task.order.owner;
            if survive(|| (task.work)(Hand::Threads(threads, &mut decoder))).is_none() {
                decoder = None; // nobody knows in which state it is
            }
            let left = decoder.map(|decoder| Idle { owner, threads, need, decoder });
            queue = lock(&self.queue);
            let gone = queue.done(left, need, beside, memory());
            // This thread takes the next task. When this one was heavy there may be room for more than that.
            if queue.tasks.len() > 1 {
                self.wake.notify_one();
            }
            if !gone.is_empty() {
                drop(queue);
                drop(gone);
                queue = lock(&self.queue);
            }
        }
    }

    fn sit(&self, mut seat: Seat) {
        let mut queue = lock(&self.queue);
        loop {
            let Some(name) = queue.find_for(&seat).filter(|_| seat.is_awake()) else {
                let (back, waited) = self.wake_cards.wait_timeout(queue, IDLE).unwrap_or_else(PoisonError::into_inner);
                queue = back;
                // Its work is over, or it may not work any more.
                if seat.is_open() && (!seat.is_awake() || waited.timed_out() && queue.find_for(&seat).is_none()) {
                    queue.open[seat.card] -= 1;
                    drop(queue);
                    seat.close();
                    queue = lock(&self.queue);
                }
                continue;
            };
            if !seat.is_open() {
                // The processor may do it all in the meantime.
                drop(queue);
                let is_open = seat.open();
                queue = lock(&self.queue);
                queue.open[seat.card] += usize::from(is_open);
                continue;
            }
            let Some(task) = queue.tasks.remove(&name) else { continue };
            if let Some(fit) = &task.order.fit {
                fit.taken(seat.card);
            }
            drop(queue);
            _ = survive(|| (task.work)(Hand::Card(&mut seat)));
            queue = lock(&self.queue);
            // After a failure it has to be opened again.
            queue.open[seat.card] -= usize::from(!seat.is_open());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::{Media, Track};
    use crate::io::{Blocks, Rank};
    use std::path::Path;

    const ROOM: usize = 1000;

    fn put(queue: &mut Queue, urgent: bool, picture: usize, length: Option<usize>) {
        let order = Order { owner: picture as u64 % 3, urgent, picture, length, fit: None };
        queue.add(Task { work: Box::new(|_| ()), order });
    }

    #[test]
    fn work_somebody_waits_for_comes_first() {
        let mut queue = Queue::default();
        [(false, 1), (false, 2), (true, 6), (false, 4), (false, 5)].into_iter().for_each(|(urgent, n)| put(&mut queue, urgent, n, Some(30)));
        queue.hurry(2);
        let order: Vec<usize> = std::iter::from_fn(|| queue.take(24, ROOM)).map(|t| t.task.order.picture).collect();
        assert_eq!(order, [2, 6, 5, 1, 4]);
    }

    #[test]
    fn no_more_at_once_than_wanted() {
        let mut queue = Queue::default();
        (0..9).for_each(|_| put(&mut queue, false, 1, Some(30)));
        let take = |queue: &mut Queue, size| std::iter::from_fn(|| queue.take(size, ROOM)).count();
        assert_eq!(take(&mut queue, 3), 3);
        queue.done(None, 7, 0, ROOM);
        assert_eq!((take(&mut queue, 3), take(&mut queue, 6)), (1, 3));
        assert_eq!((take(&mut queue, 2), queue.tasks.len()), (0, 2));
    }

    #[test]
    fn as_many_threads_as_the_memory_allows() {
        let wants = |picture, length, size, tasks| Order { owner: 0, urgent: false, picture, length, fit: None }.wants(size, ROOM, tasks);
        assert_eq!(wants(1, Some(30), 24, 100), (1, 7), "there is room for all");
        assert_eq!(wants(1, Some(30), 24, 6), (4, 13), "six tasks share 24 threads");
        assert_eq!(wants(1, Some(30), 24, 1), (8, 21));
        assert_eq!(wants(1, Some(23), 24, 1), (1, 7), "too short for more than one");
        assert_eq!(wants(12, Some(30), 24, 100), (4, 156), "only six of these fit");
        assert_eq!(wants(30, Some(30), 24, 100), (8, 630), "it does not get better than this");
        assert_eq!(wants(30, Some(30), 4, 100), (1, 210));
        assert_eq!(wants(1, None, 4, 9), (16, 37), "it brings its own threads");
    }

    #[test]
    fn heavy_tasks_wait_for_each_other() {
        let mut queue = Queue::default();
        for (urgent, picture) in [(false, 300), (false, 1), (true, 20), (true, 20), (false, 2)] {
            put(&mut queue, urgent, picture, Some(100));
        }
        let next = |queue: &mut Queue| queue.take(24, ROOM).map(|t| (t.task.order.picture, t.threads, t.need));
        assert_eq!(next(&mut queue), Some((20, 8, 420)), "urgent, and with fewer threads they would not all have work");
        assert_eq!(next(&mut queue), Some((20, 8, 420)));
        assert_eq!(next(&mut queue), Some((1, 5, 15)), "there is no room for the one before it");
        assert_eq!(next(&mut queue), Some((2, 5, 30)));
        assert_eq!(next(&mut queue), None);
        for need in [420, 420, 15] {
            assert!(queue.done(None, need, 0, ROOM).is_empty());
            assert_eq!(next(&mut queue), None, "it needs more than there is");
        }
        queue.done(None, 30, 0, ROOM);
        assert_eq!(next(&mut queue), Some((300, 8, 6300)), "one can always run");
        assert_eq!((queue.running, queue.used), (1, 6300));
    }

    #[test]
    fn beside_a_card_the_processor_does_less_at_once() {
        let mut queue = Queue::default();
        let fit = Arc::new(Fit::default());
        for owner in 0..6 {
            let order = Order { owner, urgent: false, picture: 1, length: Some(30), fit: (owner < 5).then(|| fit.clone()) };
            queue.add(Task { work: Box::new(|_| ()), order });
        }
        let next = |queue: &mut Queue| queue.take(16, ROOM).map(|t| (t.task.order.owner, t.threads));
        assert_eq!(next(&mut queue), Some((0, 3)), "no card is open");
        queue.open[1] = 3;
        assert_eq!(next(&mut queue), Some((1, 8)));
        assert_eq!(next(&mut queue), Some((2, 8)));
        assert_eq!(next(&mut queue), Some((5, 3)), "the others are left to the card");
        assert_eq!(next(&mut queue), None);
        queue.done(None, 21, 8, ROOM);
        assert_eq!(next(&mut queue), Some((3, 8)));
        // Those that take only one thread each.
        for owner in 10..20 {
            let order = Order { owner, urgent: true, picture: 1, length: Some(20), fit: Some(fit.clone()) };
            queue.add(Task { work: Box::new(|_| ()), order });
        }
        assert_eq!(next(&mut queue), None);
        queue.done(None, 21, 8, ROOM);
        let taken: Vec<_> = std::iter::from_fn(|| next(&mut queue)).collect();
        assert_eq!(taken, (10..18).map(|owner| (owner, 1)).collect::<Vec<_>>());
    }

    #[test]
    fn a_decoder_waits_for_its_film_while_there_is_room() {
        let clip = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/clip.mkv"));
        let track: Track = Media::open(Blocks::open(clip).unwrap().stream(Rank::Later, None), "clip", 0).unwrap().track().unwrap();
        let mut queue = Queue::default();
        // One thread, 7 bytes for each byte of a picture.
        let mut run = |owner: u64, picture: usize| {
            queue.add(Task { work: Box::new(|_| ()), order: Order { owner, urgent: false, picture, length: Some(1), fit: None } });
            let turn = queue.take(24, ROOM).unwrap();
            let (was_there, gone) = (turn.decoder.is_some(), turn.gone.len());
            let decoder = turn.decoder.or_else(|| Decoder::new(&track, 1, None)).unwrap();
            let left = Idle { owner, threads: turn.threads, need: turn.need, decoder };
            (was_there, gone + queue.done(Some(left), turn.need, turn.beside, ROOM).len(), queue.kept)
        };
        assert_eq!(run(1, 40), (false, 0, 280));
        assert_eq!(run(2, 40), (false, 0, 560));
        assert_eq!(run(1, 40), (true, 0, 560), "its own is still there");
        assert_eq!(run(3, 80), (false, 1, 840), "the one that waited longest goes");
        assert_eq!(run(2, 40), (false, 1, 840));
        assert_eq!(run(4, 200), (false, 3, 0), "too large to be kept");
        queue.resting = true;
        queue.running = 1;
        let left = Idle { owner: 1, threads: 1, need: 7, decoder: Decoder::new(&track, 1, None).unwrap() };
        assert_eq!(queue.done(Some(left), 0, 0, ROOM).len(), 1, "nobody will need it");
    }
}
