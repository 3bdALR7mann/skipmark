//! Local HTTP service used by the Emby and Jellyfin plugins.
//!
//! GET  /         -> small status page for people
//! GET  /health   -> the same facts as JSON
//! POST /analyze  {"path": "...", "force": false, "intros": true, "credits": true, "skip_card": false, "power": "full"}
//!                 -> same JSON as `skipmark --json`. power: "full", "medium" or "low"
//! POST /known    [the same, once for every video]  -> {"known": [true, false], "near": [0, 2]}
//!                 known: /analyze would answer at once. near: how long it would listen to the neighbours, 0 = not at all, 1 = they are on a
//!                 solid state disk in this computer, 2 = long
//! POST /stop     -> the engine ends itself
//!
//! Listens on 127.0.0.1 only. Docker Desktop containers reach it as host.docker.internal.
use crate::args::{Command, End, Line, program, words};
use crate::cache::{Cache, Stamp, VERSION, home as files, stamp};
use crate::cli::{home, joined, model};
use crate::crew;
use crate::engine::{Engine, Failure, Wish, past_card};
use crate::http::{Request, answer, ask, reason};
use crate::io::lock;
use crate::json::{self, Value, map};
use crate::keeper::{self, fallen, is_kept, keep};
use crate::letters::{stripped, whole_number};
use crate::log::{say, tell_mistakes, to_file, warn};
use crate::names::cut;
use crate::paths::{expanded, is_video, name, same};
use crate::power::Power;
use crate::sys::{answer_first, leave, local_time, quoted, step_back, still_for};
use std::collections::VecDeque;
use std::fmt::Write;
use std::io::{BufReader, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const COMMAND: Command = Command {
    options: &[("--port", Some("PORT")), ("--map", Some("SERVER_PATH=LOCAL_PATH")), ("--refine", None), ("--log", Some("FILE")), ("--stop", None)],
    target: None,
    help: "
options:
  -h, --help            show this help message and exit
  --port PORT
  --map SERVER_PATH=LOCAL_PATH
                        translate paths seen by a Docker media server, e.g.
                        /media=H:/series
  --refine              go further than Plex: move the start to the first
                        card, use the closing music
  --log FILE            write messages to a file instead of the window
  --stop                stop the engine that was started from this folder
",
};
const HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "host.docker.internal"];
/// So many files whose half answer was held back are remembered.
const REFUSED: usize = 256;
/// When a film has not moved for so long it never will.
const STUCK: Duration = Duration::from_secs(600);
const PAGE: &str = include_str!("page.html");
const JSON: &str = "application/json";

/// SERVER_PATH=LOCAL_PATH
type Folders = Vec<(String, String)>;

/// Translates a path seen by the media server into a path on this computer.
fn local_path(path: &str, folders: &Folders) -> String {
    let slash = ['/', '\\'];
    let mut folders: Vec<(&str, &str)> = folders.iter().map(|(src, dst)| (src.trim_end_matches(slash), dst.trim_end_matches(slash))).collect();
    folders.sort_by_key(|f| std::cmp::Reverse(f.0.chars().count())); // /media/films before /media
    let inside = |(root, own): (&str, &str)| {
        path.strip_prefix(root).filter(|rest| rest.is_empty() || rest.starts_with(slash)).map(|rest| format!("{own}{rest}"))
    };
    folders.into_iter().find_map(inside).unwrap_or_else(|| path.to_owned())
}

pub fn mapping(text: &str) -> Option<(String, String)> {
    text.split_once('=').filter(|(src, dst)| !src.is_empty() && !dst.is_empty()).map(|(src, dst)| (src.to_owned(), dst.to_owned()))
}

fn folders_file() -> PathBuf {
    files().join("folders.txt")
}

/// SERVER_PATH=LOCAL_PATH lines of folders.txt. Read for every request, so a change needs no restart.
fn folders() -> Folders {
    let Ok(data) = std::fs::read(folders_file()) else { return Vec::new() };
    folders_in(&data).unwrap_or_else(|| {
        warn(&format!("note: could not decode {}, save it as UTF-8", folders_file().display()));
        Vec::new()
    })
}

/// data: what the file holds, as UTF-8 or as UTF-16 with its mark. None: it is something else.
pub fn folders_in(data: &[u8]) -> Option<Folders> {
    /// Everything that ends a line somewhere.
    const ENDS: [char; 10] = ['\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}'];
    let two = |from: fn([u8; 2]) -> u16| {
        let units = data[2..].chunks(2).map(|c| Some(from(c.try_into().ok()?))).collect::<Option<Vec<_>>>()?;
        String::from_utf16(&units).ok()
    };
    let text = match data[..] {
        [0xff, 0xfe, ..] => two(u16::from_le_bytes),
        [0xfe, 0xff, ..] => two(u16::from_be_bytes),
        _ => String::from_utf8(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data).to_vec()).ok(),
    }?;
    let trimmed = |line: &str| line.split_once('=').and_then(|(src, dst)| mapping(&format!("{}={}", stripped(src), stripped(dst))));
    Some(text.split(ENDS).filter(|l| !stripped(l).starts_with('#')).filter_map(trimmed).collect())
}

fn clock(seconds: f64) -> String {
    let s = seconds as i64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#x27;")
}

#[derive(Default)]
struct State {
    done: u64,
    /// Name of the last file, and where its credits start.
    last: Option<(String, Option<f64>)>,
    /// Size and time of files whose half answer was held back once.
    refused: VecDeque<(String, Option<Stamp>)>,
}

struct Service {
    engine: Engine,
    folders: Folders,
    refine: bool,
    device: String,
    state: Mutex<State>,
}

/// The number of an answer and what it says.
type Reply = (u16, Value);

fn error(code: u16, text: impl Into<String>) -> Reply {
    (code, map([("error", Value::Text(text.into()))]))
}

/// The words Python had for a value that cannot be asked for one of its parts.
fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Int(_) | Value::Big(_) => "int",
        Value::Real(_) => "float",
        Value::Text(_) => "str",
        Value::List(_) => "list",
        Value::Map(_) => "dict",
    }
}

/// What is wrong with bytes that are no UTF-8.
fn no_text(data: &[u8], e: std::str::Utf8Error) -> String {
    let at = e.valid_up_to();
    let why = match (e.error_len(), data[at]) {
        (None, _) => "unexpected end of data",
        (_, 0x80..=0xc1 | 0xf5..) => "invalid start byte",
        _ => "invalid continuation byte",
    };
    let last = at + e.error_len().unwrap_or(data.len() - at) - 1;
    let place = if last > at { format!("bytes in position {at}-{last}") } else { format!("byte 0x{:02x} in position {at}", data[at]) };
    format!("'utf-8' codec can't decode {place}: {why}")
}

fn bad(why: impl std::fmt::Display) -> Reply {
    error(400, format!("bad request: {why}"))
}

fn in_json(data: &[u8]) -> Result<Value, Reply> {
    json::read(std::str::from_utf8(data).map_err(|e| bad(no_text(data, e)))?).map_err(bad)
}

impl Service {
    fn health(&self) -> Value {
        map([
            ("ok", true.into()),
            ("version", Value::Int(VERSION.into())),
            ("device", self.engine.model().used_device().unwrap_or_else(|| self.device.clone()).into()),
            ("refine", self.refine.into()),
            // Nothing can be missing any more, but the plugins ask for it.
            ("problem", Value::Null),
            ("problem_ar", Value::Null),
            ("blocked", false.into()),
            ("pid", Value::Int(std::process::id().into())),
            ("home", home().to_string_lossy().into_owned().into()),
        ])
    }

    fn page(&self) -> String {
        let state = lock(&self.state);
        let mut rows = vec![
            ("كشف الكتابة على", self.engine.model().used_device().unwrap_or_else(|| self.device.clone())),
            ("علامة النهاية", if self.refine { "أول ما تخلص القصة" } else { "نفس توقيت Plex" }.to_owned()),
            ("طلبات من وقت التشغيل", state.done.to_string()),
        ];
        if let Some((name, start)) = &state.last {
            rows.push(("آخر ملف", name.clone()));
            rows.push(("بداية التتر فيه", start.map_or_else(|| "ما لقى تتر".into(), clock)));
        }
        let mut all = String::new();
        for (name, value) in rows {
            _ = write!(all, "<dt>{name}</dt><dd><bdi>{}</bdi></dd>", escaped(&value));
        }
        PAGE.trim_end().replace("{rows}", &all)
    }

    /// The path and the wishes in a request, or why it is refused.
    fn read(&self, asked: &Value) -> Result<(String, Wish, bool), Reply> {
        let path = match asked {
            Value::Map(_) => asked.get("path").ok_or_else(|| bad("'path'"))?,
            Value::List(_) => return Err(bad("list indices must be integers or slices, not str")),
            Value::Text(_) => return Err(bad("string indices must be integers, not 'str'")),
            other => return Err(bad(format!("'{}' object is not subscriptable", kind(other)))),
        };
        let folders = [self.folders.clone(), folders()].concat();
        if !folders.is_empty() && path.text().is_none() {
            return Err(bad(format!("'{}' object has no attribute 'startswith'", kind(path))));
        }
        let wanted = |name: &str| asked.get(name) != Some(&Value::Bool(false));
        let force = asked.get("force").is_some_and(Value::is_something);
        let power = Power::named(asked.get("power").and_then(Value::text));
        let wish = Wish { force, intros: wanted("intros"), credits: wanted("credits"), refine: self.refine, power };
        if !(wish.intros || wish.credits) {
            return Err(error(400, "nothing asked for"));
        }
        let Some(path) = path.text() else { return Err(bad(format!("expected str, bytes or os.PathLike object, not {}", kind(path)))) };
        let path = local_path(path, &folders);
        if !is_video(&path) {
            return Err(error(415, "not a video file"));
        }
        if !Path::new(&path).is_file() {
            let help = format!(
                "file not found on the engine's computer. Media server in Docker? Write its folders in {}, for example /media=H:/series",
                folders_file().display()
            );
            return Err((404, map([("error", help.into()), ("path", path.into())])));
        }
        Ok((path, wish, asked.get("skip_card") == Some(&Value::Bool(true))))
    }

    /// For somebody who wants to know beforehand how long many videos will take. What is refused takes no time either.
    fn known(&self, all: &Value) -> Reply {
        let Value::List(all) = all else { return bad("it takes a list") };
        let knows = |asked| self.read(asked).map_or((true, 0), |(path, wish, _)| self.engine.knows(&path, wish));
        let (known, near): (Vec<Value>, Vec<Value>) = all.iter().map(knows).map(|(known, near)| (known.into(), Value::Int(near))).unzip();
        (200, map([("known", Value::List(known)), ("near", Value::List(near))]))
    }

    fn analyze(&self, path: &str, wish: Wish, skip_card: bool) -> Reply {
        let found = match self.engine.analyze(path, wish) {
            Ok(found) => found,
            Err(e) => {
                // The times of a file that was replaced must not be written for the new one.
                let what = if e == Failure::Replaced { "note" } else { "error" };
                warn(&format!("{what}: {}: {e}", name(path)));
                return error(500, cut(&e.to_string(), 300));
            }
        };
        for note in found.get("notes").map_or(&[][..], Value::list) {
            warn(&format!("note: {}: {}", name(path), note.text().unwrap_or_default()));
        }
        // Jellyfin keeps what it gets and does not ask again, so half an answer is an error. Only once: a fault that stays must not
        // hold back the marker that was found.
        let this = stamp(path); // a file that was replaced is another one
        let mut state = lock(&self.state);
        state.done += 1;
        let before = state.refused.iter().position(|r| r.0 == path);
        if found.get("failed").is_some_and(Value::is_something) && (this.is_none() || before.is_none_or(|k| state.refused[k].1 != this)) {
            while state.refused.len() >= REFUSED {
                state.refused.pop_front();
            }
            match state.refused.iter_mut().find(|r| r.0 == path) {
                Some(entry) => entry.1 = this,
                None => state.refused.push_back((path.to_owned(), this)),
            }
            let text = format!("{} could not be read, try again: {}", joined(&found, "failed", " and "), joined(&found, "notes", "; "));
            return error(500, cut(&text, 300));
        }
        if let Some(k) = before {
            state.refused.remove(k);
        }
        state.last = Some((name(path).to_owned(), found.get("credits").and_then(|c| c.get("start")).and_then(Value::number)));
        drop(state);
        (200, if skip_card { past_card(found) } else { found })
    }

    /// One connection. An answer that nobody waits for any more is not lost: it is remembered for the next try.
    fn serve(&self, mut to: TcpStream) {
        // For a caller to finish its request, and to take the answer.
        const PATIENCE: Option<Duration> = Some(Duration::from_secs(30));
        if to.set_read_timeout(PATIENCE).and(to.set_write_timeout(PATIENCE)).is_err() {
            return;
        }
        let Ok(from) = to.try_clone() else { return };
        let mut from = BufReader::new(from);
        let asked = match Request::read(&mut from) {
            Some(Ok(asked)) => asked,
            Some(Err((code, why))) => {
                note(&format!("code {code}, message {why}"));
                return self.reply(&mut to, "", false, error(code, why));
            }
            None => return,
        };
        // Web pages are refused: no browser Origin, and only known host names (DNS rebinding).
        let host = asked.header("host").to_lowercase();
        let host = host.rsplit_once(':').map_or(host.as_str(), |h| h.0);
        let ask = (asked.method.as_str(), asked.path.as_str());
        let hosts = if ask == ("POST", "/stop") { &HOSTS[..2] } else { &HOSTS };
        let allowed = asked.header("origin").is_empty() && hosts.contains(&host);
        // Docker Desktop keeps the number of a connection that ended on this side for a minute. A container does not know that, and the next
        // question with this number would wait until the minute is over.
        let last = host == HOSTS[2];
        let reply = match ask {
            ("GET" | "POST", _) if !allowed => error(403, "forbidden"),
            ("GET", "/health") => (200, self.health()),
            ("GET", "/") => {
                note(&format!("\"{}\" 200 -", asked.line));
                _ = answer(&mut to, 200, "text/html", &self.page(), last);
                return;
            }
            ("POST", "/stop") => {
                self.reply(&mut to, &asked.line, last, (200, map([("ok", true.into())])));
                thread::sleep(Duration::from_millis(200));
                leave(0);
            }
            ("POST", "/analyze" | "/known") => {
                let is_one = ask.1 == "/analyze";
                let most = if is_one { 1 << 16 } else { 1 << 20 };
                let size: Result<i64, _> = Some(asked.header("content-length")).filter(|s| !s.is_empty()).unwrap_or("0").parse();
                match size {
                    Err(_) => error(400, format!("bad request: invalid literal for int() with base 10: {}", quoted(asked.header("content-length")))),
                    Ok(size) if (1..=most).contains(&size) => {
                        let mut data = Vec::new();
                        if from.take(size as u64).read_to_end(&mut data).is_err() {
                            return; // too slow
                        }
                        let wanted = in_json(&data);
                        if is_one {
                            answer_first(false);
                            let wanted = wanted.and_then(|wanted| self.read(&wanted));
                            wanted.map_or_else(|refused| refused, |(path, wish, skip_card)| self.analyze(&path, wish, skip_card))
                        } else {
                            wanted.map_or_else(|refused| refused, |wanted| self.known(&wanted))
                        }
                    }
                    Ok(_) => error(400, "bad request size"),
                }
            }
            ("GET" | "POST", _) => error(404, "not found"),
            (method, _) => error(501, format!("Unsupported method ({})", quoted(method))),
        };
        self.reply(&mut to, &asked.line, last, reply);
    }

    /// A driver can hang, and then nobody would be served any more. It is better to fall: another engine takes over.
    fn watch(&self) {
        const FELL: i32 = 3;
        let mut stuck = false;
        loop {
            thread::sleep(Duration::from_secs(60));
            let is_still = self.engine.is_busy() && still_for() > STUCK;
            // Seen twice: the computer may only have slept.
            if is_still && stuck {
                note("nothing has moved for ten minutes, the engine gives up");
                leave(FELL);
            }
            stuck = is_still;
        }
    }

    fn reply(&self, to: &mut TcpStream, line: &str, last: bool, (code, body): Reply) {
        note(&format!("\"{line}\" {code} -"));
        _ = answer(to, code, JSON, &body.line(), last);
    }
}

fn note(text: &str) {
    warn(&format!("{} {text}", local_time()));
}

/// /health of the engine that already answers on this port, or nothing. Some other program may live there.
fn running(port: u16) -> Option<Value> {
    let (code, text) = ask(port, "GET", "/health").ok()?;
    json::read(&text).ok().filter(|v| code == 200 && v.get("ok").is_some_and(Value::is_something))
}

fn is_ours(engine: &Value) -> bool {
    same(engine.get("home").and_then(Value::text).unwrap_or_default(), &home().to_string_lossy())
}

fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_secs(2)).is_ok()
}

/// Says what came of it, in words and as a number.
fn over(gone: bool) -> i32 {
    say(if gone { "engine stopped" } else { "engine did not stop" });
    i32::from(!gone)
}

/// Stops the engine started from this same folder. Any other copy is left alone.
fn stop(port: u16) -> i32 {
    // This reaches it whatever it does. The rest is for one that was started by somebody else, and for those before 0.6.
    if let Some(gone) = keeper::end(port) {
        return over(gone);
    }
    // A very busy engine may need a moment to answer.
    let mut other = None;
    for _ in 0..3 {
        other = running(port);
        if other.is_some() || !listening(port) {
            break;
        }
    }
    let Some(other) = other else {
        let busy = listening(port);
        // It fell and waits to be started again.
        let far = !busy && keeper::is_out_of_reach(port);
        say(match (busy, far) {
            (true, _) => "the program on this port does not answer like the engine, left running",
            (_, true) => "the engine was started with more rights, left running",
            _ => "engine is not running",
        });
        return i32::from(busy || far);
    };
    if !is_ours(&other) {
        say("the engine on this port was started from another folder, left running");
        return 1;
    }
    // It may be gone before it can answer.
    if ask(port, "POST", "/stop").is_ok_and(|(code, _)| code != 200) {
        say("the process behind this port is not the engine, left running");
        return 1;
    }
    let is_gone = |_| {
        thread::sleep(Duration::from_millis(200));
        !listening(port)
    };
    over(!listening(port) || (0..50).any(is_gone))
}

/// Is this value good for this option?
pub fn check(option: &str, value: &str) -> Result<(), String> {
    match option {
        "--port" if whole_number(value).is_none() => Err(format!("invalid int value: {}", quoted(value))),
        "--map" if mapping(value).is_none() => Err("use SERVER_PATH=LOCAL_PATH".into()),
        _ => Ok(()),
    }
}

/// The whole program. Returns what it answers to whoever started it.
pub fn run() -> i32 {
    tell_mistakes();
    match COMMAND.read(&program(), &words(), check) {
        Ok(line) => start(&line),
        Err(End::Help(text)) => {
            say(text.trim_end());
            0
        }
        Err(End::Wrong(text)) => {
            warn(text.trim_end());
            2
        }
    }
}

fn start(line: &Line) -> i32 {
    let port = line.values("--port").last().map_or(Some(8765), |p| u16::try_from(whole_number(p)?).ok());
    let Some(port) = port else {
        warn("the port must be between 0 and 65535");
        return 1;
    };
    if line.has("--stop") {
        return stop(port);
    }
    if let Some(code) = keep(port) {
        return code;
    }
    step_back();
    // A shortcut of Windows does not put the variables in their places.
    let log = line.values("--log").last().map(|path| PathBuf::from(expanded(path)));
    let write_to = |starts_over: bool| {
        if let Some(Err(e)) = log.as_ref().map(|path| to_file(path, starts_over)) {
            warn(&format!("the messages cannot be written to a file: {e}"));
        }
    };
    if let Some(other) = running(port) {
        if is_ours(&other) {
            say(&format!("this engine already runs on port {port}"));
            return 0;
        }
        write_to(false);
        let version = other.get("version").map_or_else(|| "None".into(), Value::line);
        let folder = other.get("home").and_then(Value::text).filter(|h| !h.is_empty()).unwrap_or("unknown");
        say(&format!(
            "another copy of the engine (version {version}, folder {folder}) already runs on port {port}. Close it, then start this one again"
        ));
        return 1;
    }
    write_to(true);
    if let Some(why) = fallen() {
        note(&format!("the engine fell ({why}), this is a new one"));
    }
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(e) => {
            say(&format!("port {port} is used by another program: {e}"));
            return 1;
        }
    };
    let (model, _) = model();
    model.use_now();
    // Loaded now, so that a missing one is reported at the start.
    let device = match model.device() {
        Ok(device) => device,
        Err(e) => {
            warn(&e);
            return 1;
        }
    };
    say(&format!("SkipMark engine on http://127.0.0.1:{port}, text detection on: {device}"));
    let folders = line.values("--map").filter_map(mapping).collect();
    let service =
        Arc::new(Service { engine: Engine::new(Cache::open(), model), folders, refine: line.has("--refine"), device, state: Mutex::default() });
    if is_kept() {
        let service = service.clone();
        _ = thread::Builder::new().name("watch".into()).spawn(move || service.watch());
    }
    answer_first(true);
    for caller in listener.incoming().flatten() {
        let service = service.clone();
        if let Err(e) = crew::answer(move || service.serve(caller)) {
            warn(&format!("a request could not be served: {e} ({})", reason(500)));
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_of_the_media_server() {
        let folders = vec![("/media".to_owned(), "H:/series/".to_owned()), ("/media/films/".to_owned(), "G:\\films".to_owned())];
        for (path, own) in [
            ("/media/a/b.mkv", "H:/series/a/b.mkv"),
            ("/media/films/b.mkv", "G:\\films/b.mkv"),
            ("/media", "H:/series"),
            ("/mediafiles/b.mkv", "/mediafiles/b.mkv"),
            ("H:/x.mkv", "H:/x.mkv"),
        ] {
            assert_eq!(local_path(path, &folders), own);
        }
        assert_eq!(mapping("a=b=c"), Some(("a".into(), "b=c".into())));
        assert_eq!((mapping("a="), mapping("=b"), mapping("ab")), (None, None, None));
    }

    #[test]
    fn small_things() {
        assert_eq!((clock(59.9), clock(3599.0), clock(3661.0)), ("0:59".into(), "59:59".into(), "1:01:01".into()));
        assert_eq!(escaped("<a href=\"x\">'&"), "&lt;a href=&quot;x&quot;&gt;&#x27;&amp;");
        let said = |data: &[u8]| no_text(data, std::str::from_utf8(data).unwrap_err());
        assert_eq!(said(b"a\xff"), "'utf-8' codec can't decode byte 0xff in position 1: invalid start byte");
        assert_eq!(said(b"\xe2\x82("), "'utf-8' codec can't decode bytes in position 0-1: invalid continuation byte");
        assert_eq!(said(b"ab\xe2\x82"), "'utf-8' codec can't decode bytes in position 2-3: unexpected end of data");
        assert_eq!(PAGE.matches("{rows}").count(), 1);
        let folders = folders_in("\u{feff}# a = b\r\n /media = H:/series \n\nx=\u{2028}/films=G:/films".as_bytes());
        assert_eq!(folders.unwrap(), [("/media".into(), "H:/series".into()), ("/films".into(), "G:/films".into())]);
        assert_eq!((folders_in(b"\xff\xfea\0=\0b"), folders_in(b"\xff\xfea\0=\0b\0")), (None, Some(vec![("a".into(), "b".into())])));
    }
}
