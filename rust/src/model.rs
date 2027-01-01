//! The text model as a service. One thread owns it; everybody else hands in pictures and waits for the scores.
//!
//! A graphics card has to prove itself first: it gets batches of the size it will really be given and must agree with the processor in
//! every cell. Some cards are right with one picture and wrong with eight. While nobody needs the model its memory is given back.
use crate::crew;
use crate::films::{Answer, Fault};
use crate::graph::onnx;
use crate::io::lock;
use crate::keeper::fallen;
use crate::picture::{Picture, Shape, Sight};
use crate::pixels::blob;
use crate::power::{is_full, pause, threads};
use crate::sys::{moved, survive};
use crate::text::{Adapter, On, Runtime, Session, adapters, prepare_thread};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

/// The two forms pictures are given to the model in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 320 x 320, for the first detector.
    Square,
    /// 640 x 352, for the exact look at cards.
    Wide,
}

impl Kind {
    const ALL: [Kind; 2] = [Kind::Square, Kind::Wide];

    pub fn width(self) -> usize {
        [320, 640][self as usize]
    }

    pub fn height(self) -> usize {
        [320, 352][self as usize]
    }

    /// What is taken off red, green and blue.
    fn mean(self) -> [f32; 3] {
        [[100.0, 40.0, 0.0], [123.68, 116.78, 103.94]][self as usize]
    }

    /// A cell counts as text from here on.
    fn limit(self) -> f32 {
        [crate::plex::SURE, 0.9][self as usize]
    }

    fn numbers(self) -> usize {
        3 * self.width() * self.height()
    }

    pub fn cells(self) -> usize {
        self.width() / 4 * (self.height() / 4)
    }
}

/// A picture: blue, green, red.
#[derive(Clone)]
pub struct Shot {
    pub pixels: Arc<[u8]>,
    pub width: usize,
    pub height: usize,
}

impl Shot {
    /// A colour picture whose text is not known yet.
    pub fn of(sight: &Sight) -> Option<Shot> {
        sight.pixels().map(|pixels| Shot { pixels, width: Shape::Color.width(), height: Shape::Color.height() })
    }
}

type Scores = Box<[f32]>;

/// The answers somebody waits for: how many are missing, the others, what went wrong.
#[derive(Default)]
struct Basket {
    inside: Mutex<(usize, Vec<Option<Scores>>, Option<String>)>,
    full: Condvar,
}

struct Order {
    kind: Kind,
    shot: Shot,
    basket: Arc<Basket>,
    place: usize,
    answered: bool,
}

impl Drop for Order {
    /// Nobody may wait forever for one that got lost.
    fn drop(&mut self) {
        if !self.answered {
            self.settle(Err(MISTAKE.into()));
        }
    }
}

impl Order {
    fn answer(mut self, scores: Result<Scores, String>) {
        self.settle(scores);
    }

    fn settle(&mut self, scores: Result<Scores, String>) {
        self.answered = true;
        let mut inside = lock(&self.basket.inside);
        inside.0 -= 1;
        match scores {
            Ok(s) => inside.1[self.place] = Some(s),
            Err(e) => inside.2 = Some(e),
        }
        if inside.0 == 0 {
            self.basket.full.notify_all();
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Condition {
    Loading,
    /// The device, and whether it is a graphics card.
    Ready(String, bool),
    Failed(String),
}

struct Desk {
    orders: VecDeque<Order>,
    /// Colour pictures somebody may ask about.
    ahead: Vec<Weak<Picture>>,
    condition: Condition,
    /// An analysis begins, so there will be orders soon.
    wanted: bool,
    /// Somebody really wanted scores.
    used: bool,
}

struct Shared {
    desk: Mutex<Desk>,
    change: Condvar,
    /// It is worth waiting for so many pictures before they are handed in.
    full: AtomicUsize,
}

impl Shared {
    fn wait<'a>(&self, desk: MutexGuard<'a, Desk>) -> MutexGuard<'a, Desk> {
        self.change.wait(desk).unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells everybody where the model runs now.
    fn settle(&self, place: &Place) {
        let is_card = place.way.card.is_some();
        // A card does a whole batch every time, the processor only what there is.
        self.full.store(if is_card { place.batch } else { 1 }, Ordering::Relaxed);
        lock(&self.desk).condition = Condition::Ready(place.way.name().to_owned(), is_card);
        self.change.notify_all();
    }
}

/// Where the model and the library that runs it are.
#[derive(Clone, Debug)]
pub struct Places {
    pub model: PathBuf,
    pub library: PathBuf,
}

/// Why there is no answer when this program did something wrong.
const MISTAKE: &str = "a mistake in the program";

/// The message of the engine for a model that is not there.
pub const MISSING: &str = "text model is missing, run: python engine/get_model.py";

#[derive(Clone)]
pub struct Model(Arc<Shared>);

impl Model {
    /// Loads it in the background.
    pub fn start(places: Places) -> Model {
        let desk = Desk { orders: VecDeque::new(), ahead: Vec::new(), condition: Condition::Loading, wanted: true, used: false };
        let shared = Arc::new(Shared { desk: Mutex::new(desk), change: Condvar::new(), full: AtomicUsize::new(1) });
        let own = shared.clone();
        let started = std::thread::Builder::new().name("text".into()).spawn(move || {
            while survive(|| serve(&own, &places)).is_none() {
                std::thread::sleep(Duration::from_secs(1)); // what went wrong may go wrong every time
            }
        });
        if let Err(e) = started {
            lock(&shared.desk).condition = Condition::Failed(e.to_string());
        }
        Model(shared)
    }

    /// What it runs on; waits until that is known.
    pub fn device(&self) -> Result<String, String> {
        let mut desk = lock(&self.0.desk);
        loop {
            match &desk.condition {
                Condition::Loading => desk = self.0.wait(desk),
                Condition::Ready(name, _) => return Ok(name.clone()),
                Condition::Failed(e) => return Err(e.clone()),
            }
        }
    }

    /// What it runs on, if somebody has needed it already.
    pub fn used_device(&self) -> Option<String> {
        if lock(&self.0.desk).used { self.device().ok() } else { None }
    }

    /// Counts as needed from the start.
    pub fn use_now(&self) {
        lock(&self.0.desk).used = true;
    }

    /// An analysis begins: loads it again after a rest, and looks once more for a card that was too busy the last time.
    pub fn prepare(&self) {
        let mut desk = lock(&self.0.desk);
        desk.wanted = true;
        if matches!(desk.condition, Condition::Failed(_)) {
            desk.condition = Condition::Loading;
        }
        drop(desk);
        self.0.change.notify_all();
    }

    /// The scores of every picture, in the same order.
    pub fn scores(&self, kind: Kind, shots: Vec<Shot>) -> Answer<Vec<Scores>> {
        let mut pile = self.pile(kind);
        shots.into_iter().for_each(|shot| pile.add(shot));
        pile.scores()
    }

    pub fn pile(&self, kind: Kind) -> Pile {
        Pile { model: self.clone(), kind, basket: Arc::default(), held: Vec::new() }
    }

    /// Somebody may ask for the text of this colour picture: a graphics card reads it when it has nothing else to do. The processor is
    /// too slow for that.
    pub fn look(&self, picture: &Arc<Picture>) {
        let mut desk = lock(&self.0.desk);
        if matches!(desk.condition, Condition::Loading | Condition::Ready(_, true)) {
            desk.ahead.push(Arc::downgrade(picture));
            drop(desk);
            self.0.change.notify_all();
        }
    }
}

/// Pictures handed in one after the other: the first ones are looked at before the last ones are there.
pub struct Pile {
    model: Model,
    kind: Kind,
    basket: Arc<Basket>,
    /// Not handed in yet, because a card takes several at once.
    held: Vec<Order>,
}

impl Pile {
    pub fn add(&mut self, shot: Shot) {
        let mut inside = lock(&self.basket.inside);
        let place = inside.1.len();
        inside.0 += 1;
        inside.1.push(None);
        drop(inside);
        self.held.push(Order { kind: self.kind, shot, basket: self.basket.clone(), place, answered: false });
        if self.held.len() >= self.model.0.full.load(Ordering::Relaxed) {
            self.hand_in();
        }
    }

    fn hand_in(&mut self) {
        if self.held.is_empty() {
            return;
        }
        let mut desk = lock(&self.model.0.desk);
        desk.used = true;
        if let Condition::Failed(e) = desk.condition.clone() {
            drop(desk);
            return self.held.drain(..).for_each(|o| o.answer(Err(e.clone())));
        }
        desk.orders.extend(self.held.drain(..));
        drop(desk);
        self.model.0.change.notify_all();
    }

    /// The scores of all of them, in the same order.
    pub fn scores(mut self) -> Answer<Vec<Scores>> {
        self.hand_in();
        let mut inside = lock(&self.basket.inside);
        while inside.0 > 0 {
            inside = self.basket.full.wait(inside).unwrap_or_else(PoisonError::into_inner);
        }
        if let Some(e) = inside.2.take() {
            return Err(Fault::new(e));
        }
        Ok(std::mem::take(&mut inside.1).into_iter().flatten().collect())
    }
}

/// The life of the thread that owns the model.
fn serve(shared: &Shared, places: &Places) {
    prepare_thread();
    let mut finder = Finder { places, samples: Vec::new(), way: None, again: None, pause: PAUSE, rested: false };
    if fallen().is_some() {
        finder.leave_the_card();
    }
    let (mut place, mut rest): (Option<Place>, _) = (None, Duration::ZERO);
    loop {
        let mut desk = lock(&shared.desk);
        while !(desk.wanted || !desk.orders.is_empty() || !desk.ahead.is_empty()) {
            if place.is_none() {
                desk = shared.wait(desk);
                continue;
            }
            let (back, waited) = shared.change.wait_timeout(desk, IDLE).unwrap_or_else(PoisonError::into_inner);
            desk = back;
            if waited.timed_out() && !desk.wanted && desk.orders.is_empty() && desk.ahead.is_empty() {
                drop(desk);
                place = None;
                desk = lock(&shared.desk);
            }
        }
        if std::mem::take(&mut desk.wanted) {
            if finder.again.is_some_and(|t| Instant::now() >= t) || (finder.rested && is_full()) {
                (finder.way, place) = (None, None);
            } else if finder.way.as_ref().is_some_and(|w| w.card.is_none() && *w != Way::processor()) {
                (finder.way, place) = (Some(Way::processor()), None); // it may take more threads now, or fewer
            }
        }
        let Some(now) = &mut place else {
            drop(desk);
            match survive(|| finder.find()).unwrap_or_else(|| Err(MISTAKE.into())) {
                Ok(found) => {
                    shared.settle(&found);
                    place = Some(found);
                }
                Err(e) => {
                    let mut desk = lock(&shared.desk);
                    desk.condition = Condition::Failed(e.clone());
                    desk.ahead.clear();
                    let orders = std::mem::take(&mut desk.orders);
                    drop(desk);
                    shared.change.notify_all();
                    orders.into_iter().for_each(|o| o.answer(Err(e.clone())));
                }
            }
            continue;
        };
        if now.way.card.is_none() {
            desk.ahead.clear();
        }
        let kind = desk.orders.front().map_or(Kind::Wide, |o| o.kind);
        let mut batch = Vec::new();
        while batch.len() < now.batch
            && let Some(k) = desk.orders.iter().position(|o| o.kind == kind)
            && let Some(order) = desk.orders.remove(k)
        {
            batch.push(order);
        }
        // The rest of the batch costs nothing. The newest first: titles stand at the end.
        let mut more = Vec::new();
        while kind == Kind::Wide
            && batch.len() + more.len() < now.batch
            && let Some(picture) = desk.ahead.pop()
        {
            more.extend(picture.upgrade().filter(|p| p.sight().is_some_and(|s| s.map().is_none())));
        }
        drop(desk);
        let mut shots: Vec<Shot> = batch.iter().map(|o| o.shot.clone()).collect();
        more.retain(|p| p.sight().and_then(Shot::of).map(|shot| shots.push(shot)).is_some());
        if shots.is_empty() {
            continue;
        }
        let begin = Instant::now();
        let mut got = survive(|| now.run(kind, &shots)).unwrap_or_else(|| Err(MISTAKE.into()));
        let worked = begin.elapsed();
        moved();
        if let Err(e) = &got
            && now.way.card.is_some()
        {
            // The driver was reset or updated, or the computer slept: the processor takes over.
            let said: String = e.chars().take(200).collect();
            crate::log::warn(&format!("{} stopped answering, going on with the processor: {said}", now.way.name()));
            finder.leave_the_card();
            got = finder.find().and_then(|found| {
                *now = found;
                shared.settle(now);
                now.run(kind, &shots)
            });
        }
        match got {
            Ok(mut scores) => {
                more.iter().filter_map(|p| p.sight()).zip(scores.split_off(batch.len())).for_each(|(sight, s)| sight.read(&s));
                batch.into_iter().zip(scores).for_each(|(o, s)| o.answer(Ok(s)));
            }
            Err(e) => batch.into_iter().for_each(|o| o.answer(Err(e.clone()))),
        }
        if let Some(card) = &now.way.card {
            let quickest = &mut now.quickest[kind as usize];
            *quickest = worked.min(*quickest);
            rest += pause(*quickest);
            if !card.is_built_in() || rest >= REST {
                std::thread::sleep(std::mem::take(&mut rest));
            }
        }
    }
}

/// Pictures that go to a graphics card at once. More would hold it for so long that Windows may take it for dead.
const BATCH: usize = 8;
/// A built-in card that gets only a part of its time rests at least this long at once: after every rest it is slow for a while. One with
/// memory of its own is not, and it needs far less power when it rests after every batch.
const REST: Duration = Duration::from_millis(500);
/// More than this between a card and the processor, and the card is wrong. Good ones stay below 0.00004.
const APART: f32 = 0.001;
/// A card that seems slow gets this long to be quicker than the processor once: something else may keep it busy just now.
const PATIENCE: Duration = Duration::from_secs(3);
/// So many times slower than the processor, and something else must keep the card busy. One that is left out for this is worth another
/// try later, but it costs far more to leave out a good card than to use a slow one.
const BUSY: f64 = 10.0;
/// With this much memory of its own a card is quicker than any processor. Smaller ones have to show it.
const LARGE: u64 = 3 << 30;
/// So long until the first new try. The next one takes twice as long, and so on.
const PAUSE: Duration = Duration::from_secs(600);
/// After this time without work the memory is given back. It takes less than a second to load the model again.
const IDLE: Duration = Duration::from_secs(60);

/// How the model runs.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Way {
    on: On,
    /// Nothing: the processor.
    card: Option<Adapter>,
}

impl Way {
    fn processor() -> Way {
        Way { on: On::Processor(threads().min(16)), card: None }
    }

    /// The ways to use a card, the quicker one first. The built-in ones have given wrong answers with the parts of their driver.
    fn all(card: &Adapter) -> Vec<Way> {
        let quick = (!card.is_built_in()).then_some(On::Card(card.number));
        quick.into_iter().chain([On::CardAlone(card.number)]).map(|on| Way { on, card: Some(card.clone()) }).collect()
    }

    fn name(&self) -> &str {
        self.card.as_ref().map_or("CPU", |c| &c.name)
    }

    /// So many pictures are given to it at once: eight need 1.7 GB on a card, one needs 0.6.
    fn batch(&self) -> usize {
        self.card.as_ref().map_or(4, |c| ((c.memory + (1 << 29)) >> 30).clamp(1, BATCH as u64) as usize)
    }
}

/// Why a card is not used.
enum No {
    /// Its answers are wrong. That will stay so.
    Never(String),
    /// Its memory is full, its driver was just changed, or something like that: worth another try.
    Now(String),
}

fn load(places: &Places) -> Result<(Runtime, Vec<u8>), String> {
    if !places.model.is_file() {
        return Err(MISSING.into());
    }
    let read = || {
        let model = std::fs::read(&places.model).map_err(|e| format!("the text model cannot be read: {e}"))?;
        onnx(&model).map_err(|e| format!("the text model is damaged: {e}"))
    };
    std::thread::scope(|scope| {
        let runtime = scope.spawn(|| Runtime::open(&places.library));
        let model = read()?;
        Ok((runtime.join().unwrap_or_else(|_| Err("a mistake in the program".into()))?, model))
    })
}

/// Knows where the model runs best on this computer.
struct Finder<'a> {
    places: &'a Places,
    /// Pictures and what the processor says to them.
    samples: Vec<Sample>,
    /// What was found the last time.
    way: Option<Way>,
    /// A card was left out that may be good another time: from then on it is worth a look.
    again: Option<Instant>,
    pause: Duration,
    /// A card was left out because it has to rest at less than full power. At full power it may still be the quicker one.
    rested: bool,
}

impl Finder<'_> {
    fn find(&mut self) -> Result<Place, String> {
        let (runtime, model) = load(self.places)?;
        if let Some(way) = &self.way
            && let Ok(mut place) = Place::open(way, &runtime, &model)
            && (way.card.is_none() || place.prove(&self.samples, Duration::ZERO).is_ok())
        {
            return Ok(place);
        }
        let place = self.search(&runtime, &model)?;
        self.way = Some(place.way.clone());
        Ok(place)
    }

    fn leave_the_card(&mut self) {
        (self.way, self.rested) = (Some(Way::processor()), false);
        self.try_later();
    }

    fn try_later(&mut self) {
        self.again = Some(Instant::now() + self.pause);
        self.pause *= 2;
    }

    fn search(&mut self, runtime: &Runtime, model: &[u8]) -> Result<Place, String> {
        (self.again, self.rested) = (None, false);
        let (cards, mut early, mut later) = (adapters(), None, false);
        let (processor, samples) = std::thread::scope(|scope| {
            // A card of its own can get ready in the meantime. A built-in one would take away the time it is compared with.
            let first = cards.first().filter(|c| !c.is_built_in()).and_then(|c| Way::all(c).into_iter().next());
            let opened = first.map(|way| {
                scope.spawn(move || {
                    prepare_thread();
                    Place::open(&way, runtime, model)
                })
            });
            let processor = Place::open(&Way::processor(), runtime, model).and_then(|mut p| {
                let samples = if cards.is_empty() { Vec::new() } else { Sample::all(&mut p)? };
                Ok((p, samples))
            });
            early = opened.and_then(|o| o.join().ok());
            processor
        })?;
        self.samples = samples;
        for card in &cards {
            let limit = if card.memory >= LARGE { BUSY } else { 1.0 };
            let patience = if card.is_built_in() { PATIENCE / 6 } else { PATIENCE };
            let mut why = String::new();
            for way in Way::all(card) {
                let place = early.take().unwrap_or_else(|| Place::open(&way, runtime, model)).map_err(No::Now);
                match place.and_then(|mut p| Ok((p.prove(&self.samples, patience)?, p))) {
                    Ok((times, place)) if times <= limit => return Ok(place),
                    Ok((times, _)) => {
                        why = format!("it takes {times:.1} times as long as the processor");
                        later |= times > BUSY && !card.is_built_in();
                        self.rested |= !is_full();
                        break;
                    }
                    Err(No::Never(e)) => why = e,
                    Err(No::Now(e)) => (why, later) = (e, true),
                }
            }
            if !card.is_built_in() {
                crate::log::warn(&format!("{} is not used to find text: {why}", card.name));
            }
        }
        if later {
            self.try_later();
        }
        Ok(processor)
    }
}

/// Where the model runs.
struct Place {
    way: Way,
    batch: usize,
    /// One for each kind on a card, one for everything on the processor.
    sessions: Vec<Session>,
    /// What goes in: 20 MB that would have to be made anew for every batch.
    input: Vec<f32>,
    /// The quickest batch of each kind, which is the time one really needs. Any more, and the card had something else to do as well, or the
    /// computer was asleep.
    quickest: [Duration; 2],
}

impl Place {
    fn open(way: &Way, runtime: &Runtime, model: &[u8]) -> Result<Place, String> {
        let batch = way.batch();
        let sessions = if way.card.is_none() {
            vec![runtime.session(model, way.on, [0; 3])?]
        } else {
            // Not both at once, although that takes half the time: one in ten then fails somewhere in DirectML.
            let open = |kind: Kind| runtime.session(model, way.on, [batch, kind.height(), kind.width()].map(|n| n as i64));
            Kind::ALL.into_iter().map(open).collect::<Result<_, _>>()?
        };
        Ok(Place { way: way.clone(), batch, sessions, input: Vec::new(), quickest: [Duration::from_secs(2); 2] })
    }

    /// Gives it pictures with known answers, for this long while it is slower than the processor. It takes so many times as long as the
    /// processor.
    fn prove(&mut self, samples: &[Sample], patience: Duration) -> Result<f64, No> {
        let mut times = 0f64;
        for sample in samples {
            let (kind, n) = (sample.kind, sample.shots.len());
            let (first, mut best, mut turn) = (Instant::now(), f64::MAX, 0);
            while turn < n || (best > sample.time && first.elapsed() < patience) {
                // In the end every picture was at every place of the batch.
                let mixed = (turn..turn + self.batch).map(|k| k % n);
                let shots: Vec<Shot> = mixed.clone().map(|k| sample.shots[k].clone()).collect();
                let begin = Instant::now();
                let got = self.run(kind, &shots).map_err(No::Now)?;
                let took = begin.elapsed();
                best = best.min((took + pause(took)).as_secs_f64() / shots.len() as f64); // it gets this rest later too
                let mut pairs = got.iter().zip(mixed).flat_map(|(got, k)| got.iter().zip(&*sample.want[k]));
                if let Some((a, b)) = pairs.find(|&(a, b)| a.is_nan() || (a - b).abs() > APART) {
                    return Err(No::Never(format!("{a} instead of {b}")));
                }
                turn += 1;
            }
            times = times.max(best / sample.time);
        }
        Ok(times)
    }

    fn run(&mut self, kind: Kind, shots: &[Shot]) -> Result<Vec<Scores>, String> {
        let (numbers, cells) = (kind.numbers(), kind.cells());
        let is_card = self.way.card.is_some();
        let n = if is_card { self.batch } else { shots.len() };
        self.input.resize(n * numbers, 0.0);
        let (from, rest) = self.input.split_at_mut(shots.len() * numbers);
        rest.fill(0.0);
        let each = shots.len().div_ceil(4).max(1);
        crew::scope(|s| {
            for (shots, to) in shots.chunks(each).zip(from.chunks_mut(each * numbers)) {
                s.spawn(move || {
                    for (shot, to) in shots.iter().zip(to.chunks_exact_mut(numbers)) {
                        blob(&shot.pixels, (shot.width, shot.height), (kind.width(), kind.height()), kind.mean(), to);
                    }
                });
            }
        });
        let mut to = vec![0f32; n * cells];
        let session = if is_card { kind as usize } else { 0 };
        self.sessions[session].run(&self.input, (n, kind.height(), kind.width()), &mut to)?;
        Ok(to.chunks_exact(cells).take(shots.len()).map(Box::from).collect())
    }
}

/// Pictures a card is tested with, and what the processor says to them.
struct Sample {
    kind: Kind,
    shots: Vec<Shot>,
    want: Vec<Scores>,
    /// Seconds the processor needs for one.
    time: f64,
}

impl Sample {
    fn all(processor: &mut Place) -> Result<Vec<Sample>, String> {
        let shots = [sample(3, false), sample(2, true)];
        let one = |kind: Kind| {
            let mut run = || {
                let begin = Instant::now();
                Ok::<_, String>((processor.run(kind, &shots)?, begin.elapsed().as_secs_f64() / shots.len() as f64))
            };
            let ((want, first), (_, second)) = (run()?, run()?);
            if want.iter().any(|w| w.iter().filter(|&&s| s >= kind.limit()).count() < 20) {
                return Err("the text model does not find any text".to_owned());
            }
            Ok(Sample { kind, shots: shots.to_vec(), want, time: first.min(second) })
        };
        Kind::ALL.into_iter().map(one).collect()
    }
}

/// Letters of 5 x 7 points; every line is a number of five bits.
const LETTERS: [(char, [u8; 7]); 13] = [
    ('A', [14, 17, 17, 31, 17, 17, 17]),
    ('B', [30, 17, 17, 30, 17, 17, 30]),
    ('C', [14, 17, 16, 16, 16, 17, 14]),
    ('D', [30, 17, 17, 17, 17, 17, 30]),
    ('E', [31, 16, 16, 30, 16, 16, 31]),
    ('I', [14, 4, 4, 4, 4, 4, 14]),
    ('L', [16, 16, 16, 16, 16, 16, 31]),
    ('M', [17, 27, 21, 21, 17, 17, 17]),
    ('N', [17, 25, 21, 19, 17, 17, 17]),
    ('P', [30, 17, 17, 30, 16, 16, 16]),
    ('R', [30, 17, 17, 30, 20, 18, 17]),
    ('S', [15, 16, 16, 14, 1, 1, 30]),
    ('T', [31, 4, 4, 4, 4, 4, 4]),
];

/// Names on black, or over a picture. size: points of the picture for one of a letter.
fn sample(size: usize, scene: bool) -> Shot {
    const W: usize = 640;
    const H: usize = 360;
    let mut pixels = vec![0u8; W * H * 3];
    for (k, p) in pixels.as_chunks_mut().0.iter_mut().enumerate() {
        let (x, y) = (k % W, k / W);
        let level = if scene { 40 + (x / 9 + y / 7 * 5) % 60 + (x * y / 997) % 17 } else { 16 };
        *p = [level, level * 3 / 4, level / 2].map(|v| v as u8);
    }
    for (line, words) in ["DIRECTED", "SAMPLE NAME", "PRINCIPAL CAST", "TEST CARD"].iter().enumerate() {
        let (left, top) = (90 + line * 34, 40 + line * 76);
        for (k, letter) in words.chars().enumerate() {
            let Some((_, rows)) = LETTERS.iter().find(|l| l.0 == letter) else { continue };
            for (y, row) in rows.iter().enumerate() {
                for x in (0..5).filter(|x| row >> (4 - x) & 1 == 1) {
                    for spot in 0..size * size {
                        let at = (top + y * size + spot / size) * W + left + (k * 6 + x) * size + spot % size;
                        pixels[at * 3..at * 3 + 3].fill(235);
                    }
                }
            }
        }
    }
    Shot { pixels: pixels.into(), width: W, height: H }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_hold_letters() {
        for (size, scene) in [(3, false), (2, true)] {
            let shot = sample(size, scene);
            assert_eq!(shot.pixels.len(), 640 * 360 * 3);
            let bright = shot.pixels.as_chunks::<3>().0.iter().filter(|p| p[0] == 235).count();
            assert!(bright > 400 * size * size && bright < 900 * size * size, "{bright}");
        }
    }

    #[test]
    fn a_missing_model_is_said() {
        let nowhere = PathBuf::from("does not exist");
        let model = Model::start(Places { model: nowhere.clone(), library: nowhere });
        assert_eq!(model.used_device(), None);
        let shot = Shot { pixels: vec![0; 12].into(), width: 2, height: 2 };
        assert_eq!(model.scores(Kind::Wide, vec![shot]).unwrap_err().text, MISSING);
        assert_eq!(model.device(), Err(MISSING.to_owned()));
        assert_eq!(model.scores(Kind::Wide, Vec::new()), Ok(Vec::new()));
    }
}
