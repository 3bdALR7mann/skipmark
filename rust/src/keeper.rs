//! The engine does everything in one process: when a codec or a driver falls over a film, all of it is gone. So a small process waits
//! beside it and starts it again. The plugins ask once more and get their answer: the graphics cards have a rest then, and what they do
//! the processor can do too.
use crate::cli::home;
use crate::paths::plain;
use crate::sha1::hex;
use crate::sys::{self, fall, hold, leave, let_fall, tell, tie, when_told};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, thread};

/// Set for the process that does the work: what the one before it fell over, or nothing.
const BEFORE: &str = "SKIPMARK_BEFORE";
/// Set for it too: the number of the one that keeps it.
const KEEPER: &str = "SKIPMARK_KEEPER";
/// After one that did not live this long the next one waits, every time a little longer.
const SOON: Duration = Duration::from_secs(60);
const LONGEST: u64 = 20;

/// Is there somebody to start the engine again?
pub fn is_kept() -> bool {
    env::var_os(BEFORE).is_some()
}

/// What the engine before this one fell over.
pub fn fallen() -> Option<String> {
    env::var(BEFORE).ok().filter(|why| !why.is_empty())
}

/// The sign for the engine of this folder on this port to end.
fn sign(port: u16) -> String {
    format!("skipmark-{}", hex(format!("{}|{port}", plain(&home().to_string_lossy())).as_bytes()))
}

/// Ends the engine of this folder on this port whatever it does: it may hang, or wait to be started again. None: there is none. False: it
/// was told, and does not end. Where the processor is busy with something else that can take half a minute.
pub fn end(port: u16) -> Option<bool> {
    let sign = sign(port);
    let is_gone = |_| {
        thread::sleep(Duration::from_millis(50));
        !tell(&sign)
    };
    tell(&sign).then(|| (0..1200).any(is_gone))
}

/// Is there one that was started with more rights than this program has?
pub fn is_out_of_reach(port: u16) -> bool {
    sys::is_out_of_reach(&sign(port))
}

/// Has another process do the work until it wants to end, and says with which number it did. None: this is the one to do it.
pub fn keep(port: u16) -> Option<i32> {
    if is_kept() {
        let_fall(env::var(KEEPER).ok().and_then(|number| number.parse().ok()));
        hold(&sign(port));
        return None;
    }
    let program = env::current_exe().ok()?;
    when_told(&sign(port), || leave(0));
    let (mut why, mut falls) = (String::new(), 0);
    loop {
        let start = Instant::now();
        let mut engine = Command::new(&program);
        engine.args(env::args_os().skip(1)).env(BEFORE, &why).env(KEEPER, std::process::id().to_string());
        let mut engine = engine.spawn().ok()?;
        tie(&engine);
        let end = engine.wait().ok()?;
        let Some(fell) = fall(end) else { return Some(end.code().unwrap_or(1)) };
        why = fell;
        falls = if start.elapsed() < SOON { falls + 1 } else { 0 };
        thread::sleep(Duration::from_secs(falls.min(LONGEST)));
    }
}
