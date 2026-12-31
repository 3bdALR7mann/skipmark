//! What the detectors see of the files. They only know numbers: the real files stand behind it, or made up ones in the tests.
use crate::num::thousandths;
pub use crate::picture::TextMap;
use crate::picture::{Picture, Pictures, Shape, Window};
use crate::pixels::Clip;
use crate::plex::Reading;
use crate::slides::LateRows;
use std::fmt;
use std::sync::{Arc, Mutex};

/// Why something could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub text: String,
    /// The file has no audio track at all. Any other failure may be gone at the next try.
    pub silent: bool,
}

impl Fault {
    pub fn new(text: impl Into<String>) -> Fault {
        Fault { text: text.into(), silent: false }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Fault {}

pub type Answer<T> = Result<T, Fault>;

/// Pictures per second.
pub type Rate = (i64, i64);

/// Parts of a film, each with the second it begins at.
pub type Clips = Arc<Vec<(f64, Clip)>>;

/// What is remembered of a file, because the next episodes of the season ask for the same.
#[derive(Default)]
pub struct Kept {
    pub rows: Mutex<Option<Arc<LateRows>>>,
    pub clips: Mutex<Option<Clips>>,
}

pub trait Films: Sync {
    fn pictures(&self, file: usize, window: Window) -> Answer<Pictures>;

    /// These windows will be asked for soon. It changes no answer, only the time it takes.
    fn expect(&self, _file: usize, _windows: &[Window]) {}

    /// The key pictures of the first seconds, with their times.
    fn key_pictures(&self, file: usize, seconds: i64) -> Answer<(Vec<f64>, Clip)>;

    fn text_maps(&self, pictures: &[Arc<Picture>]) -> Answer<Vec<TextMap>>;

    /// One picture every two seconds from this second to the end of the file, measured as Plex does it.
    fn readings(&self, file: usize, from: i64) -> Answer<Vec<Reading>>;

    fn duration(&self, file: usize) -> Answer<f64>;

    fn kept(&self, file: usize) -> &Kept;
}

/// A length that is 0 in thousandths means no end at all: that is how ffmpeg takes it, and the engine was tuned with it.
pub fn window(start: f64, length: f64, rate: Rate, shape: Shape) -> Window {
    let length = Some(thousandths(length) * 1000).filter(|&l| l != 0);
    Window { start: thousandths(start.max(0.0)) * 1000, length, fps: rate, shape }
}

/// Grey pictures as one block.
pub fn clip(films: &dyn Films, file: usize, start: f64, length: f64, rate: Rate, shape: Shape) -> Answer<Clip> {
    let pictures = films.pictures(file, window(start, length, rate, shape))?;
    let mut clip = Clip::new(shape.width(), shape.height());
    clip.data.reserve_exact(pictures.len() * clip.size());
    for p in &pictures {
        clip.data.extend_from_slice(p.grey());
    }
    Ok(clip)
}

/// The same moment in another episode: its number, and how many seconds later the shared sound comes there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pair {
    pub file: usize,
    pub shift: f64,
}

/// An opening or a closing sequence.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub start: f64,
    pub end: f64,
    pub confidence: &'static str,
    pub method: String,
    pub more: More,
}

/// What else is known of it.
#[derive(Clone, Debug, PartialEq)]
pub enum More {
    Nothing,
    /// The end of a quotation or the name of the episode on black that follows the opening.
    CardEnd(f64),
    /// All the stretches of the first detector.
    Segments(Vec<(f64, f64)>),
    /// Where the first detector put the start.
    PlexStyle(Option<f64>),
}
