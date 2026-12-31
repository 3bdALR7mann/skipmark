//! Made up films, the same ones on both sides: a library of pictures, and for every film which of them stands where.
use crate::value::{Value, doubles};
use skipmark::credits::{self, Ends, Music, Tape, find_credits, logo_mask, refined_credits};
use skipmark::films::{Answer, Fault, Films, Found, Kept, More, Pair};
use skipmark::intro::{self, Run, Sound};
use skipmark::opening::{Near, find_intro, find_opening, tail_runs};
use skipmark::picture::{Picture, Pictures, Shape, Sight, TextMap, Window};
use skipmark::pixels::Clip;
use skipmark::plex::{self, Reading};
use skipmark::refine::{self, Kind, Side};
use skipmark::shared::{self, Heard};
use skipmark::{slides, titles};
use std::sync::Arc;

/// Steps of the time line in a second.
const STEPS: i64 = 24;
const SECOND: i64 = 1_000_000;

struct Card {
    /// By shape.
    shown: [Arc<Picture>; 4],
    reading: Reading,
}

struct Film {
    duration: f64,
    /// Which picture stands there, for every step.
    line: Vec<u32>,
    keys: (Vec<f64>, Vec<u32>),
    /// Reading fails between these, in microseconds.
    broken: (i64, i64),
    sound: Option<Arc<Sound>>,
    /// Where the second sound begins.
    tail: Option<(f64, Arc<Sound>)>,
    kept: Kept,
}

#[derive(Default)]
pub struct World {
    cards: Vec<Card>,
    films: Vec<Film>,
}

impl World {
    /// The picture numbers of a window.
    fn numbers(&self, file: usize, start: i64, length: Option<i64>, (num, den): (i64, i64)) -> Answer<Vec<u32>> {
        let film = &self.films[file];
        let whole = film.line.len() as i64 * SECOND / STEPS;
        let end = length.map_or(whole, |l| whole.min(start + l));
        if length.is_some_and(|l| l < 0) || (start < film.broken.1 && film.broken.0 < end) {
            return Err(Fault::new(format!("film {file} cannot be read")));
        }
        let times = (0..).map(|k| start + k * SECOND * den / num).take_while(|&t| t < end);
        Ok(times.map(|t| film.line[(t * STEPS / SECOND) as usize]).collect())
    }
}

impl Films for World {
    fn pictures(&self, file: usize, w: Window) -> Answer<Pictures> {
        Ok(self.numbers(file, w.start, w.length, w.fps)?.into_iter().map(|k| self.cards[k as usize].shown[w.shape as usize].clone()).collect())
    }

    fn key_pictures(&self, file: usize, seconds: i64) -> Answer<(Vec<f64>, Clip)> {
        self.numbers(file, 0, Some(seconds * SECOND), (1, 1))?;
        let (times, numbers) = &self.films[file].keys;
        let mut clip = Clip::new(64, 36);
        let mut at = Vec::new();
        for (&t, &k) in times.iter().zip(numbers).filter(|(t, _)| **t < seconds as f64) {
            at.push(t);
            clip.data.extend_from_slice(self.cards[k as usize].shown[Shape::TinyBars as usize].grey());
        }
        Ok((at, clip))
    }

    fn text_maps(&self, pictures: &[Arc<Picture>]) -> Answer<Vec<TextMap>> {
        Ok(pictures.iter().map(|p| p.sight().unwrap().map().unwrap().clone()).collect())
    }

    fn readings(&self, file: usize, from: i64) -> Answer<Vec<Reading>> {
        // A film that cannot be read there gives no pictures.
        let numbers = self.numbers(file, from * SECOND, None, (1, 2)).unwrap_or_default();
        Ok(numbers.into_iter().map(|k| self.cards[k as usize].reading).collect())
    }

    fn duration(&self, file: usize) -> Answer<f64> {
        Ok(self.films[file].duration)
    }

    fn kept(&self, file: usize) -> &Kept {
        &self.films[file].kept
    }
}

fn index(v: &Value) -> usize {
    v.int() as usize
}

fn numbers(v: &Value) -> Vec<usize> {
    v.list().iter().map(index).collect()
}

fn pairs(v: &Value) -> Vec<Pair> {
    v.list().iter().map(|p| Pair { file: index(&p.list()[0]), shift: p.list()[1].real() }).collect()
}

fn side(v: &Value) -> Side {
    if v.text() == "start" { Side::Start } else { Side::End }
}

fn number(v: usize) -> Value {
    Value::Int(v as i64)
}

fn text(v: impl Into<String>) -> Value {
    Value::Text(v.into())
}

fn list<T>(all: impl IntoIterator<Item = T>, one: impl Fn(T) -> Value) -> Value {
    Value::List(all.into_iter().map(one).collect())
}

fn maybe<T>(v: Option<T>, one: impl Fn(T) -> Value) -> Value {
    v.map_or(Value::Nothing, one)
}

fn from_pairs(v: Vec<Pair>) -> Value {
    list(v, |p| Value::List(vec![number(p.file), Value::Real(p.shift)]))
}

fn two((a, b): (f64, f64)) -> Value {
    Value::List(vec![Value::Real(a), Value::Real(b)])
}

fn from_runs(v: &[Run]) -> Value {
    list(v, |&(a, b)| Value::List(vec![number(a), number(b)]))
}

fn to_runs(v: &Value) -> Vec<Run> {
    v.list().iter().map(|r| (index(&r.list()[0]), index(&r.list()[1]))).collect()
}

fn yes(v: bool) -> Value {
    Value::Int(i64::from(v))
}

fn answered<T>(v: Answer<T>, one: impl Fn(T) -> Value) -> Value {
    match v {
        Ok(v) => one(v),
        Err(e) => Value::List(vec![text("error"), text(e.text)]),
    }
}

fn found(f: Found) -> Value {
    let more = match f.more {
        More::Nothing => Value::Nothing,
        More::CardEnd(t) => Value::Real(t),
        More::Segments(all) => list(all, two),
        More::PlexStyle(t) => maybe(t, Value::Real),
    };
    Value::List(vec![Value::Real(f.start), Value::Real(f.end), text(f.confidence), text(f.method), more])
}

/// An answer, and what was reported on the way.
fn noted(work: impl FnOnce(&mut dyn FnMut(Fault)) -> Answer<Option<Found>>) -> Value {
    let mut notes = Vec::new();
    let answer = work(&mut |e| notes.push(text(e.text)));
    Value::List(vec![answered(answer, |f| maybe(f, found)), Value::List(notes)])
}

fn grey(v: &Value) -> Vec<Arc<Picture>> {
    let (shape, data) = (v.shape(), v.bytes());
    data.chunks_exact(shape[1] * shape[2]).map(|p| Arc::new(Picture::Grey(p.into()))).collect()
}

fn clip(v: &Value) -> Clip {
    let shape = v.shape();
    Clip { width: shape[2], height: shape[1], data: v.bytes().to_vec() }
}

fn sound(v: &Value) -> Arc<Sound> {
    Sound::new(v.words())
}

fn flags(v: &Value) -> Vec<bool> {
    v.bytes().iter().map(|&v| v != 0).collect()
}

fn kinds(v: &Value) -> Vec<Kind> {
    v.bytes().iter().map(|&v| [Kind::Dark, Kind::Lettering, Kind::Picture][v as usize]).collect()
}

fn music(v: &Value) -> Vec<Music> {
    v.list().iter().map(|r| r.list()).map(|r| Music { from: r[0].real(), to: r[1].real(), share: r[2].real() }).collect()
}

/// One of several questions in a row to the same tape: what it has read already must not change an answer.
fn ask(tape: &Tape, q: &[Value]) -> Value {
    let real = |k: usize| q[k].real();
    match q[0].text() {
        "first_card" => answered(tape.first_card(real(1), q[2].int(), index(&q[3])), Value::Real),
        "follow_music" => answered(tape.follow_music(real(1), &music(&q[2])), Value::Real),
        "has_card" => answered(tape.has_card(real(1), real(2), index(&q[3])), yes),
        "names_before" => answered(tape.names_before(real(1)), Value::Real),
        "only_cards" => answered(tape.only_cards(real(1), real(2)), yes),
        "next_card" => answered(tape.next_card(real(1), real(2)), |t| maybe(t, Value::Int)),
        "first_scene" => answered(tape.first_scene(real(1), real(2), index(&q[3])), |t| maybe(t, Value::Real)),
        "past_last_scene" => answered(tape.past_last_scene(q[1].int(), q[2].int()), Value::Int),
        "shot_start" => answered(tape.shot_start(q[1].int()), Value::Int),
        "brief_sign" => answered(tape.brief_sign(q[1].int(), q[2].int()), yes),
        "still_black" => answered(tape.still_black(q[1].int()), yes),
        other => panic!("unknown question {other}"),
    }
}

impl World {
    fn library(&mut self, a: &[Value]) {
        let (tiny, bars, small, sights, maps) = (grey(&a[0]), grey(&a[1]), grey(&a[2]), &a[3], &a[5]);
        let (sights, maps) = (sights.bytes().as_chunks::<{ 64 * 36 }>().0, maps.bytes().as_chunks::<{ 160 * 88 }>().0);
        let readings = a[6].doubles();
        self.cards = (0..tiny.len())
            .zip(a[4].doubles())
            .zip(sights.iter().zip(maps))
            .zip(readings.as_chunks::<5>().0)
            .map(|(((k, entropy), (sight, map)), r)| {
                let map: TextMap = map.iter().map(|&v| v != 0).collect();
                let sight = Arc::new(Picture::Sight(Sight::known(entropy, sight[..].into(), map)));
                Card {
                    shown: [tiny[k].clone(), bars[k].clone(), small[k].clone(), sight],
                    reading: Reading { ent: r[0], peak: r[1], n: r[2] as usize, x: r[3], y: r[4] },
                }
            })
            .collect();
    }

    fn season(&mut self, a: &[Value]) {
        let film = |v: &Value| {
            let f = v.list();
            Film {
                duration: f[0].real(),
                line: f[1].words(),
                keys: (f[2].doubles(), f[3].words()),
                broken: (f[4].int(), f[5].int()),
                sound: f[6].some(sound),
                tail: f[7].some(|v| (v.list()[0].real(), sound(&v.list()[1]))),
                kept: Kept::default(),
            }
        };
        self.films = a.iter().map(film).collect();
    }

    /// Forgets what is remembered of the films.
    fn forget(&mut self) {
        self.films.iter_mut().for_each(|f| f.kept = Kept::default());
    }

    fn heads(&self, files: &Value) -> Vec<Near> {
        numbers(files).into_iter().filter_map(|f| self.films[f].sound.clone().map(|s| (f, s))).collect()
    }

    fn heard(&self, file: usize) -> Option<Heard> {
        self.films[file].tail.clone().map(|(from, sound)| Heard { file, from, sound })
    }

    fn tails(&self, files: &Value) -> Vec<Heard> {
        numbers(files).into_iter().filter_map(|f| self.heard(f)).collect()
    }

    pub fn answer(&mut self, name: &str, a: &[Value]) -> Value {
        match name {
            "library" => {
                self.library(a);
                return Value::Nothing;
            }
            "season" => {
                self.season(a);
                return Value::Nothing;
            }
            "forget" => {
                self.forget();
                return Value::Nothing;
            }
            _ => {}
        }
        let real = |k: usize| a[k].real();
        match name {
            "events" => {
                let (cuts, blacks) = refine::events(&clip(&a[0]));
                Value::List(vec![list(cuts, number), from_runs(&blacks)])
            }
            "near" => list(refine::near(&a[0].bytes().iter().map(|&v| v != 0).collect::<Vec<_>>(), index(&a[1])), yes),
            "rows_of" => {
                let row = |r: &slides::Row<usize>| {
                    let first = r.first.map_or(Vec::new(), |(there, melts)| vec![number(there), number(melts)]);
                    Value::List([vec![number(r.from), number(r.to)], first].concat())
                };
                list(slides::rows_of(&clip(&a[0])), |rows| list(&rows, row))
            }
            "quick_cuts" => list(slides::quick_cuts(&clip(&a[0])), number),
            "black_frames" => list(slides::black_frames(&clip(&a[0])), yes),
            "barred" => list(slides::barred(&clip(&a[0])), yes),
            "alike" => {
                let (p, q) = (clip(&a[0]), clip(&a[1]));
                let (p, q) = if a[2].int() != 0 {
                    (shared::soft_patterns(&p), shared::soft_patterns(&q))
                } else {
                    (shared::patterns(&p), shared::patterns(&q))
                };
                list(p.iter().zip(&q), |(p, q)| yes(shared::alike(p, q, a[2].int() != 0)))
            }
            "compare" => {
                let both = intro::compare(&sound(&a[0]), &sound(&a[1]));
                Value::List(vec![from_runs(&both.0), from_runs(&both.1)])
            }
            "candidate_shifts" => list(intro::candidate_shifts(&sound(&a[0]), &sound(&a[1])), Value::Int),
            "exact_runs" => from_runs(&intro::exact_runs(&sound(&a[0]), &sound(&a[1]))),
            "consensus" => {
                let each: Vec<Vec<Run>> = a[0].list().iter().map(to_runs).collect();
                let got = intro::consensus(&each, index(&a[1]), a[2].int() != 0);
                maybe(got, |(s, e, n)| Value::List(vec![Value::Real(s), Value::Real(e), Value::Int(n)]))
            }
            "tail_runs" => {
                let others: Vec<Arc<Sound>> = a[1].list().iter().map(sound).collect();
                list(tail_runs(&sound(&a[0]), &others), |m| Value::List(vec![Value::Real(m.from), Value::Real(m.to), Value::Real(m.share)]))
            }
            "segment" => {
                let all = a[0].doubles();
                let readings: Vec<Reading> =
                    all.as_chunks::<5>().0.iter().map(|r| Reading { ent: r[0], peak: r[1], n: r[2] as usize, x: r[3], y: r[4] }).collect();
                maybe(plex::segment(&readings), |s| from_runs(&s))
            }
            "measure" => {
                let r = plex::measure(a[0].bytes(), &a[1].singles());
                Value::List(vec![Value::Real(r.ent), Value::Real(r.peak), number(r.n), Value::Real(r.x), Value::Real(r.y)])
            }
            "total" => Value::Real(skipmark::num::total(a[0].doubles())),
            "percentile32" => Value::Real(skipmark::num::percentile32(&a[0].singles(), a[1].real()).into()),
            "last_equal" => {
                let same: Vec<bool> = a[0].bytes().iter().map(|&v| v != 0).collect();
                Value::List(vec![
                    maybe(shared::first_equal(&same, index(&a[1])), number),
                    maybe(shared::last_equal(&same, index(&a[1]), real(2)), number),
                ])
            }
            "agreed" => maybe(shared::agreed(&a[0].doubles(), index(&a[1])), Value::Real),
            // From here on the first number is the film.
            "opening_edge" => {
                let got = refine::opening_edge(self, index(&a[0]), real(1), side(&a[2]), real(3), a[4].int() != 0, &pairs(&a[5]));
                answered(got, |(t, why)| Value::List(vec![Value::Real(t), text(why)]))
            }
            "snap" => {
                answered(refine::snap(self, index(&a[0]), real(1), side(&a[2]), real(3)), |(t, why)| Value::List(vec![Value::Real(t), text(why)]))
            }
            "fade_in" => answered(refine::fade_in(self, index(&a[0]), real(1)), Value::Real),
            "card_start" => answered(refine::card_start(self, index(&a[0]), real(1)), Value::Real),
            "dark_scene" => answered(refine::dark_scene(self, index(&a[0]), real(1), real(2)), |t| maybe(t, Value::Real)),
            "shared_card" => answered(refine::shared_card(self, index(&a[0]), real(1), &pairs(&a[2]), a[3].int() != 0), |c| {
                maybe(c, |c| Value::List(vec![Value::Real(c.start), Value::Real(c.end), yes(c.shared)]))
            }),
            "same_moment" => answered(refine::same_moment(self, index(&a[0]), real(1), real(2), a[3].text(), &pairs(&a[4]), real(5)), yes),
            "equal_frames" => {
                let got = shared::equal_frames(self, index(&a[0]), &pairs(&a[1]), real(2), real(3), index(&a[4]), a[5].int() != 0);
                answered(got, |all| list(all, |same| list(same, yes)))
            }
            "opening_start" => answered(shared::opening_start(self, index(&a[0]), real(1), &pairs(&a[2])), |t| maybe(t, Value::Real)),
            "opening_last" => answered(shared::opening_last(self, index(&a[0]), real(1), &pairs(&a[2])), |t| maybe(t, Value::Real)),
            "same_opening" => answered(shared::same_opening(self, index(&a[0]), real(1), real(2), &pairs(&a[3]), index(&a[4])), |f| list(f, number)),
            "own_picture" => answered(shared::own_picture(self, index(&a[0]), real(1), real(2)), yes),
            "black_until" => answered(shared::black_until(self, index(&a[0]), real(1), real(2)), yes),
            "shared_cut" => answered(shared::shared_cut(self, index(&a[0]), real(1), &pairs(&a[2])), Value::Real),
            "shared_start" => {
                let file = index(&a[0]);
                let me = self.heard(file).unwrap();
                answered(shared::shared_start(self, file, self.films[file].duration, &me, &self.tails(&a[1]), real(2)), |s| {
                    maybe(s, |(at, pairs)| Value::List(vec![Value::Real(at), from_pairs(pairs)]))
                })
            }
            "late_rows" => answered(slides::late_rows(self, index(&a[0])), |rows| {
                let row = |r: &slides::Row<f64>| doubles(&[vec![r.from, r.to], r.first.map_or(Vec::new(), |f| vec![f.0, f.1])].concat());
                list(rows.iter(), |rows| list(rows, row))
            }),
            "behind_the_scenes" => answered(slides::behind_the_scenes(self, index(&a[0]), real(1)), |t| maybe(t, Value::Real)),
            "scene_between" => answered(slides::scene_between(self, index(&a[0]), real(1), real(2)), yes),
            "clips" => {
                answered(titles::clips(self, index(&a[0])), |all| list(all.iter(), |(lo, c)| Value::List(vec![Value::Real(*lo), number(c.len())])))
            }
            "find_title" => noted(|report| titles::find_title(self, index(&a[0]), &numbers(&a[1]), report)),
            "tape" => {
                let logo = flags(&a[1]);
                let tape = Tape::new(self, index(&a[0]), self.films[index(&a[0])].duration, &logo);
                list(a[2].list(), |q| ask(&tape, q.list()))
            }
            "walk_back" => answered(credits::walk_back(self, index(&a[0]), real(1)), Value::Real),
            "same_text" => answered(credits::same_text(self, index(&a[0]), real(1), &pairs(&a[2]), &flags(&a[3])), yes),
            "flickers" => answered(credits::flickers(self, index(&a[0]), real(1), real(2), &flags(&a[3])), yes),
            "dark_places" => list(titles::dark_places(&a[0].doubles(), &clip(&a[1])), two),
            "lettering_on_black" => yes(titles::lettering_on_black(&clip(&a[0]))),
            "matched" => maybe(titles::matched(&clip(&a[0]), &clip(&a[1])), |(hit, shift)| Value::List(vec![list(hit, number), Value::Int(shift)])),
            "next_card" => answered(titles::next_card(self, index(&a[0]), real(1)), |t| maybe(t, Value::Real)),
            "plain_around" => answered(titles::plain_around(self, index(&a[0]), real(1), real(2), a[3].int() != 0), |t| maybe(t, two)),
            "settled" => yes(titles::settled(&clip(&a[0]))),
            "still" => {
                let c = clip(&a[0]);
                yes(titles::still(&c, 0, c.len()))
            }
            "edges_of" => {
                maybe(titles::edges_of(&clip(&a[0]), a[1].int(), a[2].int(), a[3].int() != 0), |(p, q)| Value::List(vec![number(p), number(q)]))
            }
            "together" => {
                let sets: Vec<_> = a[0].list().iter().map(|v| v.words().into_iter().map(|k| k as usize).collect()).collect();
                list(titles::together(&sets), |(votes, first, last)| Value::List(vec![number(votes), number(first), number(last)]))
            }
            "after_cards" => {
                let others: Vec<Vec<Kind>> = a[1].list().iter().map(kinds).collect();
                let (last, stop) = refine::after_cards(&kinds(&a[0]), &others, real(2), index(&a[3]));
                Value::List(vec![Value::Real(last), number(stop)])
            }
            "montage" => {
                let (file, mut notes) = (index(&a[0]), Vec::new());
                let got = slides::montage(self, file, self.films[file].duration, &numbers(&a[1]), a[2].some(Value::real), &mut |e| {
                    notes.push(text(e.text))
                });
                Value::List(vec![answered(got, |row| maybe(row, two)), Value::List(notes)])
            }
            "black_before" => number(shared::black_before(&clip(&a[0]), &clip(&a[1]))),
            "logo_mask" => answered(logo_mask(self, index(&a[0]), self.films[index(&a[0])].duration), |m| list(m, yes)),
            "detect" => answered(plex::detect(self, index(&a[0]), self.films[index(&a[0])].duration), |s| list(s, two)),
            "find_credits" => answered(find_credits(self, index(&a[0]), self.films[index(&a[0])].duration), |f| maybe(f, found)),
            "find_intro" => {
                let file = index(&a[0]);
                let (film, heads) = (&self.films[file], self.heads(&a[1]));
                noted(|report| find_intro(self, file, film.duration, film.sound.as_ref().unwrap(), &heads, report))
            }
            "find_opening" => {
                let file = index(&a[0]);
                let film = &self.films[file];
                noted(|report| find_opening(self, file, film.duration, film.sound.as_ref(), &self.heads(&a[1]), &numbers(&a[1]), report))
            }
            "refined_credits" => {
                let file = index(&a[0]);
                let runs = music(&a[2]);
                let (me, near) = (self.heard(file), self.tails(&a[1]));
                let ends = Ends { runs: &runs, me: me.as_ref(), near: &near };
                // Without the neighbours for the closing montage, when the fourth one says so.
                let others = if a.get(3).is_some_and(|v| v.int() == 0) { Vec::new() } else { numbers(&a[1]) };
                noted(|report| refined_credits(self, file, self.films[file].duration, ends, &others, report))
            }
            other => panic!("unknown question {other}"),
        }
    }
}
