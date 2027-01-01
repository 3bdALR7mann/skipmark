//! `skipmark <video or folder> [--json] [--edl] [--force] [--refine] [--skip-card]`
use crate::args::{Command, End, program, words};
use crate::cache::Cache;
use crate::engine::{Engine, Wish, past_card};
use crate::json::Value;
use crate::log::{say, tell_mistakes, warn};
use crate::model::{Model, Places};
use crate::names::beside;
use crate::paths::{is_video, join, name};
use crate::power::Power;
use crate::sys::{is_link, open_complaint};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const COMMAND: Command = Command {
    options: &[("--json", None), ("--edl", None), ("--force", None), ("--refine", None), ("--skip-card", None)],
    target: Some("target"),
    help: "
Find intro and end credits in local video files.

positional arguments:
  target

options:
  -h, --help   show this help message and exit
  --json
  --edl        write a .edl file next to each video
  --force      ignore cached results
  --refine     go further than Plex: move the start to the first card, use the
               closing music
  --skip-card  the opening also covers a quotation on black that follows it
",
};

/// The folder this program is in: the model and the library for it are there as well.
pub fn home() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_owned)).unwrap_or_default()
}

/// The text model, being loaded. EAST_MODEL and SKIPMARK_ONNX name other files.
pub fn model() -> (Model, Places) {
    let named = |setting: &str, name: &str| std::env::var_os(setting).filter(|v| !v.is_empty()).map_or_else(|| home().join(name), PathBuf::from);
    let library = if cfg!(windows) { "onnxruntime.dll" } else { "libonnxruntime.so" };
    let places = Places { model: named("EAST_MODEL", "east_public.pb"), library: named("SKIPMARK_ONNX", library) };
    (Model::start(places.clone()), places)
}

/// All videos in a folder and the folders below it. Links to folders are not followed, but a junction is, or a disk that was put into a
/// folder. `around`: the folders with those that led here.
fn videos(folder: &str, all: &mut Vec<String>, around: &mut Vec<PathBuf>) {
    // A folder that breaks off is left out, as one that cannot be read at all.
    let Ok(entries) = fs::read_dir(folder).and_then(Iterator::collect::<io::Result<Vec<_>>>) else { return };
    for entry in entries {
        let path = join(folder, &entry.file_name().to_string_lossy());
        if !fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
            if is_video(&path) {
                all.push(path);
            }
        } else if !entry.file_type().is_ok_and(|t| t.is_symlink()) {
            videos(&path, all, around);
        } else if !is_link(Path::new(&path)) {
            around.push(fs::canonicalize(folder).unwrap_or_default());
            // One that leads back to where it is would never end.
            let back = fs::canonicalize(&path).map_or(around.len() > 8, |to| around.iter().any(|a| a.starts_with(&to)));
            if !back {
                videos(&path, all, around);
            }
            around.pop();
        }
    }
}

/// Kodi/MPlayer style sidecar; action 3 = commercial break (skippable). An existing one is never overwritten.
pub fn write_edl(answer: &Value) -> io::Result<Option<String>> {
    let path = beside(answer.get("file").and_then(Value::text).unwrap_or_default(), ".edl");
    if Path::new(&path).exists() {
        return Ok(None);
    }
    let time = |part: &Value, name: &str| part.get(name).and_then(Value::number).unwrap_or(0.0);
    let line = |part: &Value| format!("{:.3}\t{:.3}\t3{}", time(part, "start"), time(part, "end"), if cfg!(windows) { "\r\n" } else { "\n" });
    let lines: String = ["intro", "credits"].iter().filter_map(|n| answer.get(n)).filter(|p| p.is_something()).map(line).collect();
    if lines.is_empty() {
        return Ok(None);
    }
    OpenOptions::new().write(true).create_new(true).open(&path)?.write_all(lines.as_bytes())?;
    Ok(Some(path))
}

fn show(part: Option<&Value>) -> String {
    let Some(part) = part.filter(|p| p.is_something()) else { return "-".into() };
    let number = |name: &str| part.get(name).and_then(Value::number).unwrap_or(0.0);
    let text = |name: &str| part.get(name).and_then(Value::text).unwrap_or_default();
    format!("{:.1} -> {:.1} ({}, {})", number("start"), number("end"), text("confidence"), text("method"))
}

/// The texts of a list, with something between them.
pub fn joined(answer: &Value, name: &str, between: &str) -> String {
    let all: Vec<&str> = answer.get(name).map_or(&[][..], Value::list).iter().filter_map(Value::text).collect();
    all.join(between)
}

/// The whole program. Returns what it answers to whoever started it.
pub fn run() -> i32 {
    tell_mistakes();
    let line = match COMMAND.read(&program(), &words(), |_, _| Ok(())) {
        Ok(line) => line,
        Err(End::Help(text)) => {
            say(text.trim_end());
            return 0;
        }
        Err(End::Wrong(text)) => {
            warn(text.trim_end());
            return 2;
        }
    };
    let target = line.target.clone().unwrap_or_default();
    let mut files = vec![target.clone()];
    if fs::metadata(&target).is_ok_and(|m| m.is_dir()) {
        files.clear();
        videos(&target, &mut files, &mut Vec::new());
        files.sort_unstable();
    }
    let wish = Wish { force: line.has("--force"), intros: true, credits: true, refine: line.has("--refine"), power: Power::Full };
    let engine = Engine::new(Cache::open(), model().0);
    let mut bad = false;
    for file in files {
        let answer = match engine.analyze(&file, wish) {
            Ok(answer) if line.has("--skip-card") => past_card(answer),
            Ok(answer) => answer,
            Err(e) => {
                bad = true;
                warn(&format!("FAILED {file}: {e}"));
                continue;
            }
        };
        if answer.get("failed").is_some_and(Value::is_something) {
            // No .edl with half of the answer: an existing one is never written again.
            bad = true;
            warn(&format!("FAILED {file}: {}: {}", joined(&answer, "failed", " and "), joined(&answer, "notes", "; ")));
        } else if line.has("--edl")
            && let Err(e) = write_edl(&answer)
        {
            bad = true;
            let path = beside(answer.get("file").and_then(Value::text).unwrap_or_default(), ".edl");
            warn(&format!("FAILED {file}: cannot write the .edl file: {}", open_complaint(&e, &path)));
        }
        let text = if line.has("--json") {
            answer.line()
        } else {
            format!("{}\n  intro   {}\n  credits {}", name(&file), show(answer.get("intro")), show(answer.get("credits")))
        };
        if !say(&text) {
            return 1;
        }
    }
    i32::from(bad)
}
