//! Answers questions of `tests/port_check.py`: the same input goes to the Python function and to the one here, and the answers have to
//! be the same to the last bit.
use skipmark::args::{End, Line};
use skipmark::letters::{digit, is_word, whole_number};
use skipmark::{cli, json, names, num, paths, pixels, server, sys};
use std::io::{self, BufReader, BufWriter, Read, Write};

mod films;
mod value;
mod world;

use films::Open;
use value::{Value, bytes, doubles, read, singles, write};
use world::World;

fn two((a, b): (&str, &str)) -> Value {
    Value::List(vec![Value::Text(a.into()), Value::Text(b.into())])
}

/// What the two programs understand of a line of words, or what they say about it.
fn command(program: &str, words: &[Value]) -> Value {
    let words: Vec<String> = words.iter().map(|w| w.text().to_owned()).collect();
    let is = |line: &Line, option: &str| Value::Int(line.has(option).into());
    let text = |t: Option<&str>| t.map_or(Value::Nothing, |t| Value::Text(t.into()));
    let found = if program.contains("server") {
        server::COMMAND.read(program, &words, server::check).map(|line| {
            let port = line.values("--port").last().map_or(8765, |p| whole_number(p).unwrap());
            let maps = line.values("--map").map(|m| server::mapping(m).map(|(from, to)| two((&from, &to))).unwrap()).collect();
            vec![Value::Int(port), Value::List(maps), is(&line, "--refine"), text(line.values("--log").last()), is(&line, "--stop")]
        })
    } else {
        cli::COMMAND.read(program, &words, |_, _| Ok(())).map(|line| {
            let options = cli::COMMAND.options.iter().map(|o| is(&line, o.0));
            options.chain([text(line.target.as_deref())]).collect()
        })
    };
    match found {
        Ok(all) => Value::List(all),
        Err(End::Help(said) | End::Wrong(said)) => Value::Text(said),
    }
}

fn answer(world: &mut World, open: &mut Open, name: &str, a: &[Value]) -> Value {
    match name {
        "command" => command(a[0].text(), a[1].list()),
        "quoted" => Value::Text(sys::quoted(a[0].text())),
        "sum32" => Value::Real(num::sum32(&a[0].singles()).into()),
        "sum64" => Value::Real(num::sum64(&a[0].doubles())),
        "spread32" => {
            let s = num::spread32(&a[0].singles());
            Value::List(vec![Value::Real(s.mean.into()), Value::Real(s.std.into())])
        }
        "std_of" => Value::Real(num::std_of(a[0].bytes())),
        "percentile_u8" => Value::Real(num::Levels::of(a[0].bytes()).percentile(a[1].real())),
        "percentile_u8_single" => Value::Real(num::Levels::of(a[0].bytes()).percentile32(a[1].real()).into()),
        "median_u8" => Value::Real(num::Levels::of(a[0].bytes()).median()),
        "percentile" => Value::Real(num::percentile(&a[0].doubles(), a[1].real())),
        "median" => Value::Real(num::median(&a[0].doubles())),
        "round3" => Value::Real(num::round3(a[0].real())),
        "thousandths" => Value::Int(num::thousandths(a[0].real())),
        "logs" => doubles(&a[0].doubles().iter().map(|&x| sys::ln(x)).collect::<Vec<_>>()),
        "blur" => {
            let s = a[0].shape();
            singles(s, &pixels::blur(a[0].bytes(), s[1], s[0], a[1].int() as usize))
        }
        "grow" => {
            let s = a[0].shape();
            let mask: Vec<bool> = a[0].bytes().iter().map(|&v| v != 0).collect();
            bytes(s, pixels::grow(&mask, s[1], s[0], a[1].int() as usize).into_iter().map(u8::from).collect())
        }
        "entropy" => Value::Real(pixels::entropy_of(a[0].bytes())),
        "tenth" => {
            let s = a[0].shape();
            bytes(&[s[0] / 10, s[1] / 10], pixels::tenth(a[0].bytes(), s[1], s[0]))
        }
        "blob" => {
            let s = a[0].shape();
            let (w, h) = (a[1].int() as usize, a[2].int() as usize);
            let mut out = vec![0f32; 3 * w * h];
            pixels::blob(a[0].bytes(), (s[1], s[0]), (w, h), [a[3].real() as f32, a[4].real() as f32, a[5].real() as f32], &mut out);
            singles(&[1, 3, h, w], &out)
        }
        "letters" => {
            let all: Vec<u8> = a[0].text().chars().map(|c| digit(c).map_or(is_word(c).into(), |d| 10 + d as u8)).collect();
            bytes(&[all.len()], all)
        }
        "small" => Value::Text(a[0].text().to_lowercase()),
        "split" => two(paths::split(a[0].text())),
        "extension" => two(paths::extension(a[0].text())),
        "is_video" => Value::Int(paths::is_video(a[0].text()).into()),
        "join" => Value::Text(paths::join(a[0].text(), a[1].text())),
        "absolute" => Value::Text(paths::absolute(a[0].text())),
        "expanded" => Value::Text(paths::expanded(a[0].text())),
        "folders_in" => {
            let all = server::folders_in(a[0].bytes()).unwrap_or_default();
            Value::List(all.iter().map(|(src, dst)| two((src, dst))).collect())
        }
        "episode_key" => {
            names::episode_key(a[0].text()).map_or(Value::Nothing, |k| Value::List(vec![Value::Int(k.0.into()), Value::Int(k.1.into())]))
        }
        "show_title" => Value::Text(names::show_title(a[0].text())),
        "plain_title" => {
            let (title, year) = names::plain_title(a[0].text());
            Value::List(vec![Value::Text(title), year.map_or(Value::Nothing, |y| Value::Int(y.into()))])
        }
        "neighbours" => {
            let mut trouble = Vec::new();
            let near = names::neighbours(a[0].text(), &mut trouble);
            Value::List([near, trouble].map(|all| Value::List(all.into_iter().map(Value::Text).collect())).into())
        }
        "json" => match json::read(a[0].text()) {
            Ok(v) => Value::List(vec![Value::Text(v.line()), Value::Text(v.lines())]),
            Err(wrong) => Value::Text(wrong),
        },
        other => open.answer(other, a).unwrap_or_else(|| world.answer(other, a)),
    }
}

fn main() -> io::Result<()> {
    skipmark::sys::step_back();
    let (mut from, mut to) = (BufReader::new(io::stdin().lock()), BufWriter::new(io::stdout().lock()));
    let (mut size, mut world, mut open) = ([0u8; 4], World::default(), Open::default());
    while from.read_exact(&mut size).is_ok() {
        let mut data = vec![0u8; u32::from_le_bytes(size) as usize];
        from.read_exact(&mut data)?;
        let Value::List(all) = read(&mut &data[..]) else { panic!("a list was expected") };
        let Value::Text(name) = &all[0] else { panic!("a name was expected") };
        let mut out = Vec::new();
        write(&answer(&mut world, &mut open, name, &all[1..]), &mut out);
        to.write_all(&(out.len() as u32).to_le_bytes())?;
        to.write_all(&out)?;
        to.flush()?;
    }
    Ok(())
}
