//! Real files: the pictures and sounds `tests/odd_files.py` asks for, as numbers that stand for them.
use crate::value::Value;
use skipmark::film::{Film, LONG, Press, QUICK};
use skipmark::films;
use skipmark::io::Rank;
use skipmark::picture::{Picture, Shape, Window};
use skipmark::plex::glance;
use skipmark::sha1::Sha1;
use std::path::Path;
use std::sync::atomic::Ordering;

/// They are named after the options of ffmpeg in the Python engine.
const SHAPES: [(&str, Shape); 4] = [("tiny", Shape::Tiny), ("bars", Shape::TinyBars), ("small", Shape::SmallBars), ("colour", Shape::Color)];

#[derive(Default)]
pub struct Open(Option<Film>);

fn trouble() -> Value {
    Value::Text("trouble".into())
}

/// PORT_KEEP: a folder that gets the bytes themselves too.
fn digest(data: &[u8]) -> String {
    let mut sum = Sha1::default();
    sum.update(data);
    let name = &sum.hex()[..16];
    if let Some(folder) = std::env::var_os("PORT_KEEP") {
        _ = std::fs::write(Path::new(&folder).join(name), data);
    }
    name.into()
}

fn window(a: &[Value]) -> Window {
    if a[0].text() == "jpeg" {
        return glance(a[1].int());
    }
    let (_, shape) = SHAPES.into_iter().find(|s| s.0 == a[4].text()).expect("no such shape");
    let fps = a[3].real();
    films::window(a[1].real(), a[2].real(), if fps < 1.0 { (1, (1.0 / fps) as i64) } else { (fps as i64, 1) }, shape)
}

impl Open {
    pub fn answer(&mut self, name: &str, a: &[Value]) -> Option<Value> {
        let counts = || Value::List([&QUICK, &LONG].map(|n| Value::Int(n.load(Ordering::Relaxed) as i64)).into());
        Some(match name {
            "film_open" => {
                let film = Film::open(Path::new(a[0].text()), |_| ());
                if let (Ok(film), "long") = (&film, a[1].text()) {
                    film.give_up();
                }
                self.0 = film.ok();
                Value::Int(self.0.is_some().into())
            }
            "film_ways" => counts(),
            "film_expect" => {
                let windows: Vec<Window> = a[0].list().iter().map(|ask| window(ask.list())).collect();
                self.0.iter().for_each(|film| film.expect(&windows));
                Value::Nothing
            }
            "film_ask" => self.0.as_ref().map_or_else(trouble, |film| ask(film, a)),
            _ => return None,
        })
    }
}

fn ask(film: &Film, a: &[Value]) -> Value {
    let list = |all: Vec<Value>| Value::List(all);
    match a[0].text() {
        "duration" if film.info().duration < 0 => trouble(),
        "duration" => Value::Real(film.info().duration as f64 / 1e6),
        "sound" => match film.sound(a[1].int(), a[2].int(), Rank::Beginning).0 {
            Ok(all) if !all.is_empty() => list(all.into_iter().map(|v| Value::Int(v.into())).collect()),
            _ => trouble(),
        },
        "keys" => film
            .key_pictures(a[1].int())
            .map_or_else(|_| trouble(), |all| list(all.iter().flat_map(|(time, p)| [Value::Real(*time), Value::Text(digest(p.grey()))]).collect())),
        _ => {
            let window = window(a);
            let mut press = Press::new(window.fps).expect("no JPEG");
            let mut one = |p: &Picture| match p {
                Picture::Grey(points) => digest(points),
                Picture::Sight(sight) => digest(&sight.pixels().expect("the pixels are gone")),
                other => press.take(other, None).map_or_else(|e| e.to_string(), |(pixels, ..)| digest(pixels)),
            };
            film.frames(window).map_or_else(|_| trouble(), |all| list(all.iter().map(|p| Value::Text(one(p))).collect()))
        }
    }
}
