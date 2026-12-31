//! Messages: to the window, or to a file when the engine has none.
use crate::io::lock;
use crate::sys::reason;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Bytes after which the file starts over, even across long uptimes.
const LIMIT: u64 = 1 << 20;

struct Log {
    path: PathBuf,
    file: File,
    /// Another engine may write to the same file: then it only grows.
    starts_over: bool,
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);

/// Nobody can take the file away while messages are written to it.
fn open(path: &Path, from_the_start: bool) -> io::Result<File> {
    let mut how = OpenOptions::new();
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut how, 3); // others can read and write it
    if from_the_start { how.write(true).truncate(true) } else { how.append(true) }.create(true).open(path)
}

impl Log {
    fn write(&mut self, text: &str) -> io::Result<()> {
        if self.starts_over
            && self.file.stream_position()? > LIMIT
            && let Ok(fresh) = open(&self.path, true)
        {
            self.file = fresh;
        }
        self.file.write_all(text.as_bytes())
    }
}

/// Sends all messages to a file from now on.
pub fn to_file(path: &Path, starts_over: bool) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let big = starts_over && fs::metadata(path).is_ok_and(|m| m.len() > LIMIT);
    let mut file = open(path, big)?;
    file.seek(io::SeekFrom::End(0))?;
    *lock(&LOG) = Some(Log { path: path.to_owned(), file, starts_over });
    Ok(())
}

fn put(text: &str, window: &mut dyn Write) -> io::Result<()> {
    let text = if cfg!(windows) { format!("{text}\n").replace('\n', "\r\n") } else { format!("{text}\n") };
    match &mut *lock(&LOG) {
        Some(log) => log.write(&text),
        None => window.write_all(text.as_bytes()).and_then(|()| window.flush()),
    }
}

/// An answer. False: it did not get through.
pub fn say(text: &str) -> bool {
    let done = put(text, &mut io::stdout().lock());
    // Whoever has gone does not want to hear of it. But the disk may be full.
    if let Err(e) = &done
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        let (code, said) = reason(e);
        warn(&format!("cannot write the answer: [Errno {code}] {said}"));
    }
    done.is_ok()
}

/// A complaint. Nobody can be told when it does not get through.
pub fn warn(text: &str) {
    _ = put(text, &mut io::stderr().lock());
}

/// A mistake of this program is written where all the messages go.
pub fn tell_mistakes() {
    std::panic::set_hook(Box::new(|mistake| warn(&mistake.to_string())));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_log_starts_over() {
        let path = std::env::temp_dir().join(format!("skipmark-log-{}.txt", std::process::id()));
        let mut log = Log { path: path.clone(), file: open(&path, false).unwrap(), starts_over: true };
        let line = "x".repeat(400 << 10);
        for (k, size) in [1, 2, 3, 1].into_iter().enumerate() {
            log.write(&line).unwrap();
            assert_eq!(fs::metadata(&path).unwrap().len(), size * line.len() as u64, "{k}");
        }
        assert_eq!(fs::remove_file(&path).is_err(), cfg!(windows));
        drop(log);
        #[cfg(windows)]
        fs::remove_file(path).unwrap();
    }
}
