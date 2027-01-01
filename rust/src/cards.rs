//! Graphics cards decode beside the processor. Together they are two to three times as fast as the processor alone.
//!
//! FFmpeg reads the stream itself either way: which pictures there are and when they are shown does not depend on the card, only their
//! points come from it. Those have to be the same to the last bit, so for every film the first pictures of a card are compared with those
//! of the processor before one is used. What a card cannot do goes back to the processor.
use crate::crew;
use crate::ffi::{Card, Decoder, Track, Trouble};
use crate::film::{Piece, Tools};
use crate::keeper::fallen;
use crate::pool;
use crate::power;
use crate::sys::{go_first, share, survive};
use crate::text::{Adapter, adapters};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// So many cards are used at most.
pub const CARDS: usize = 4;
/// So many threads keep one card busy. The built-in ones take the memory of the computer, and gain little from a third.
const SEATS: usize = 3;
const SEATS_BUILT_IN: usize = 2;
/// What a thread needs on the card for 4K video, and what stays free for others.
const SEAT: usize = 400 << 20;
const FREE: usize = 1536 << 20;
/// So many packets are decoded twice to compare them. Tasks with fewer than the smaller number prove nothing.
const PROBE: usize = 16;
const PROOF: usize = 12;
/// After so many failures in a row a film stays with the processor.
const STRIKES: u8 = 3;
/// A card that cannot be opened is tried again after this time. After a fall all of them rest so long.
const REST: Duration = Duration::from_secs(600);

const UNKNOWN: u8 = 0;
const CHECKING: u8 = 1;
const GOOD: u8 = 2;
const BAD: u8 = 3;

/// What the cards are for a film. Changed only while the queue of tasks is locked, or by the thread that checks.
#[derive(Default)]
pub struct Fit {
    state: [AtomicU8; CARDS],
    strikes: [AtomicU8; CARDS],
    /// A film with broken pictures is not for cards: they show something else there, and the driver of Intel falls over them now and then.
    damaged: AtomicBool,
}

impl Fit {
    /// May this card take a task with so many packets?
    pub fn lets(&self, card: usize, packets: usize) -> bool {
        match self.state[card].load(Ordering::Acquire) {
            _ if self.damaged.load(Ordering::Acquire) => false,
            GOOD => true,
            UNKNOWN => packets >= PROOF,
            _ => false,
        }
    }

    /// A card takes its first task: the others wait until it is known what it is worth.
    pub fn taken(&self, card: usize) {
        _ = self.state[card].compare_exchange(UNKNOWN, CHECKING, Ordering::AcqRel, Ordering::Acquire);
    }

    /// It did not come to that task: another one has to show it.
    pub fn given_back(&self, card: usize) {
        _ = self.state[card].compare_exchange(CHECKING, UNKNOWN, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Will one of the cards that are open help with this film? open: so many threads each of them has.
    pub fn is_helped(&self, open: &[usize; CARDS]) -> bool {
        !self.damaged.load(Ordering::Acquire) && self.state.iter().zip(open).any(|(state, &n)| n > 0 && state.load(Ordering::Acquire) != BAD)
    }

    fn set(&self, card: usize, state: u8) {
        self.state[card].store(state, Ordering::Release);
    }
}

/// A thread at a card, with what it has open there.
pub struct Seat {
    pub card: usize,
    /// Its place among so many at this card.
    place: (usize, usize),
    adapter: Arc<Adapter>,
    device: Option<Card>,
    /// With the number of the film.
    decoder: Option<(u64, Decoder)>,
    tools: Tools,
    /// No use before this time.
    tired: Option<Instant>,
}

/// Sends threads to all cards of this computer.
pub fn start() {
    let tired = fallen().map(|_| Instant::now() + REST);
    for (card, adapter) in adapters().into_iter().take(CARDS).enumerate() {
        let seats = if adapter.is_built_in() {
            share(8, SEATS_BUILT_IN * SEAT) / SEAT
        } else {
            (usize::try_from(adapter.memory).unwrap_or(usize::MAX).saturating_sub(FREE) / SEAT).clamp(1, SEATS)
        };
        let adapter = Arc::new(adapter);
        for k in 0..seats {
            let seat = Seat { card, place: (k, seats), adapter: adapter.clone(), device: None, decoder: None, tools: Tools::default(), tired };
            // Without the thread the processor does it all.
            _ = std::thread::Builder::new().name(format!("card {card}.{k}")).spawn(move || {
                go_first();
                pool::sit(seat);
            });
        }
    }
}

impl Seat {
    /// The film it has a decoder for.
    pub fn film(&self) -> Option<u64> {
        self.decoder.as_ref().map(|d| d.0)
    }

    pub fn is_open(&self) -> bool {
        self.device.is_some()
    }

    /// Does it make sense to give it something?
    pub fn is_awake(&self) -> bool {
        self.place.0 < power::seats(self.place.1) && self.tired.is_none_or(|until| Instant::now() >= until)
    }

    pub fn open(&mut self) -> bool {
        self.device = Card::open(self.adapter.number, self.adapter.vendor);
        self.tired = self.device.is_none().then(|| Instant::now() + REST);
        self.is_open()
    }

    /// Gives back all the memory.
    pub fn close(&mut self) {
        (self.decoder, self.tools) = Default::default();
        self.device = None;
    }

    /// Has the card decode for a film: `work` gets the decoder and makes small pictures of what comes out. False: the processor has to
    /// do what is left.
    pub fn decode(
        &mut self,
        film: u64,
        track: &Track,
        fit: &Fit,
        pieces: &[Arc<Piece>],
        work: impl FnOnce(&mut Decoder, &mut Tools) -> Result<(), Trouble>,
    ) -> bool {
        let done = survive(|| self.decode_with(film, track, fit, pieces, work));
        let strikes = &fit.strikes[self.card];
        if matches!(done, Some(Ok(true))) {
            strikes.store(0, Ordering::Relaxed);
            return true;
        }
        // Nobody knows in which state it is now.
        self.close();
        if matches!(done, Some(Err(Trouble::DAMAGED | Trouble::REFUSED))) {
            fit.damaged.store(true, Ordering::Release);
            pool::look_again();
        }
        if done.is_none() || strikes.fetch_add(1, Ordering::Relaxed) + 1 >= STRIKES {
            fit.set(self.card, BAD);
            pool::look_again();
        }
        false
    }

    fn decode_with(
        &mut self,
        film: u64,
        track: &Track,
        fit: &Fit,
        pieces: &[Arc<Piece>],
        work: impl FnOnce(&mut Decoder, &mut Tools) -> Result<(), Trouble>,
    ) -> Result<bool, Trouble> {
        let checking = fit.state[self.card].load(Ordering::Acquire) == CHECKING;
        if self.film() != Some(film) {
            (self.decoder, self.tools) = Default::default();
            let decoder = self.device.as_ref().and_then(|card| Decoder::new(track, 1, Some(card)));
            self.decoder = decoder.map(|d| (film, d));
        }
        let Some((_, decoder)) = &mut self.decoder else {
            fit.set(self.card, BAD);
            return Ok(false);
        };
        if checking {
            let pieces = &pieces[..pieces.len().min(PROBE)];
            let own = crew::scope(|scope| {
                let own = scope.spawn(|| Decoder::new(track, PROBE as i32 / 2, None).ok_or(Trouble(-12)).and_then(|mut d| sums(&mut d, pieces)));
                (sums(decoder, pieces), own.join().unwrap_or(Err(Trouble(-1))))
            });
            let state = match &own {
                (_, Err(_)) => UNKNOWN, // that says nothing about the card
                (Ok(card), Ok(own)) if card == own && !own.is_empty() => GOOD,
                _ => BAD,
            };
            fit.set(self.card, state);
            pool::look_again();
            own.1?;
            if matches!(own.0, Err(Trouble::REFUSED)) {
                return Ok(false); // the processor had no complaint: nothing is wrong with the film, only this card cannot do it
            }
            own.0?;
            if state != GOOD {
                return Ok(false);
            }
        }
        work(decoder, &mut self.tools).map(|()| true)
    }
}

/// The times of all pictures, each with a number made of all its points.
fn sums(decoder: &mut Decoder, pieces: &[Arc<Piece>]) -> Result<Vec<(i64, u64)>, Trouble> {
    let mut all = Vec::new();
    for piece in pieces.iter().map(Some).chain([None]) {
        decoder.send(piece.map(|p| &p.packet))?;
        while let Some(pts) = decoder.receive()? {
            decoder.settle(false)?;
            all.push((pts, decoder.sum().ok_or(Trouble(-22))?));
        }
    }
    decoder.flush();
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::Media;
    use crate::io::{Blocks, Rank};

    /// Everything in a clip.
    fn clip(name: &str) -> (Track, Vec<Arc<Piece>>) {
        let path = format!("{}/tests/{name}", env!("CARGO_MANIFEST_DIR"));
        let source = Blocks::open(path.as_ref()).unwrap();
        let mut media = Media::open(source.stream(Rank::Pictures, None), &path, 0).unwrap();
        let track = media.track().unwrap();
        let pieces = std::iter::from_fn(|| media.next_packet()).map(|(packet, facts)| Arc::new(Piece { packet, facts })).collect();
        (track, pieces)
    }

    /// With an FFmpeg that was built without it everything is still right, only slow, and nothing else says so.
    #[cfg(windows)]
    #[test]
    fn cards_are_for_hevc() {
        assert!(clip("clip-hevc.mkv").0.is_for_cards());
    }

    /// Four seconds from one encoder and four from another one, and only the first is in the header: a decoder that comes back from the
    /// second part is like a new one.
    #[test]
    fn a_decoder_forgets_what_it_learned() {
        let (track, pieces) = clip("clip-glued.mkv");
        let (first, second) = pieces.split_at(96);
        let new = || Decoder::new(&track, 4, None).unwrap();
        let (one, mut used) = (sums(&mut new(), first).unwrap(), new());
        assert_eq!((one.len(), sums(&mut used, second).unwrap().len()), (96, 96));
        assert!(sums(&mut used, first).unwrap() == one);
    }

    /// Tells which cards of this computer it could look at.
    #[test]
    fn a_card_shows_what_the_processor_shows() {
        let (track, pieces) = clip("clip-hevc.mkv");
        let own = |pieces: &[_]| sums(&mut Decoder::new(&track, 4, None).unwrap(), pieces);
        let on = |adapter: &Adapter, pieces: &[_]| {
            let card = Card::open(adapter.number, adapter.vendor)?;
            Some(sums(&mut Decoder::new(&track, 1, Some(&card))?, pieces))
        };
        // The others are made with the help of this one.
        let mut short = pieces.clone();
        short.remove(1);
        let all = own(&pieces).unwrap();
        assert_eq!((all.len(), own(&short)), (192, Err(Trouble::DAMAGED)));
        for adapter in adapters().iter().take(CARDS) {
            let shown = on(adapter, &pieces);
            println!("{}: {}", adapter.name, matches!(shown, Some(Ok(_))));
            if let Some(Ok(shown)) = shown {
                assert!(shown == all, "{}", adapter.name);
                assert_eq!(on(adapter, &short), Some(Err(Trouble::DAMAGED)), "{}", adapter.name);
            }
        }
    }
}
