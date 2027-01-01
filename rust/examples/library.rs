//! Answers for many files in one process, with the time each one took and how its windows were read:
//!
//!     library <list>     where every line is `plex` or `refine`, a tab, and the path of a video
//!
//! Prints one line of JSON for each. EAST_MODEL and SKIPMARK_ONNX name the model and its library.
use skipmark::cache::Cache;
use skipmark::engine::{Engine, Wish};
use skipmark::film::{DECODED, LONG, QUICK};
use skipmark::json::{Value, map};
use skipmark::power::Power;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

fn main() {
    skipmark::sys::step_back();
    let list = std::env::args().nth(1).expect("the list of files");
    let list = std::fs::read_to_string(list).expect("the list can be read");
    let begin = Instant::now();
    let (model, _) = skipmark::cli::model();
    model.use_now();
    let engine = Engine::new(Cache::open(), model);
    eprintln!("{:?} after {:.2} s", engine.model().device(), begin.elapsed().as_secs_f64());
    for line in list.lines() {
        let Some((mode, path)) = line.split_once('\t') else { continue };
        let numbers = || [&QUICK, &LONG, &DECODED[0], &DECODED[1]].map(|n| n.load(Relaxed) as i64);
        let (before, begin) = (numbers(), Instant::now());
        let answer = engine.analyze(path, Wish { force: false, intros: true, credits: true, refine: mode == "refine", power: Power::Full });
        let mut row = map([("file", path.into()), ("mode", mode.into()), ("secs", Value::Real(begin.elapsed().as_secs_f64()))]);
        for (name, (now, before)) in ["quick", "long", "processor", "cards"].into_iter().zip(numbers().into_iter().zip(before)) {
            row.set(name, Value::Int(now - before));
        }
        match answer {
            Ok(answer) => row.set("result", answer),
            Err(e) => row.set("error", Value::Text(e.to_string())),
        }
        println!("{}", row.line());
    }
    skipmark::sys::leave(0)
}
