//! The small pictures the detectors look at.
use crate::credits::{MAP, PICTURE};
use crate::ffi::Frame;
use crate::io::lock;
use crate::pick::Ratio;
use crate::pixels::{entropy_of, tenth};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Shape {
    /// 64x36 grey, stretched.
    Tiny,
    /// 64x36 grey with black bars.
    TinyBars,
    /// 160x90 grey with black bars.
    SmallBars,
    /// 640x360 blue, green, red with black bars.
    Color,
    /// At least 320 in both directions, on its way to JPEG; without the pictures that no other one needs.
    Jpeg,
}

impl Shape {
    pub const ALL: [Shape; 5] = [Shape::Tiny, Shape::TinyBars, Shape::SmallBars, Shape::Color, Shape::Jpeg];

    pub const fn bit(self) -> u8 {
        1 << self as u8
    }

    pub fn width(self) -> usize {
        [64, 64, 160, 640, 320][self as usize]
    }

    pub fn height(self) -> usize {
        [36, 36, 90, 360, 320][self as usize]
    }

    /// Bytes of one picture.
    pub fn size(self) -> usize {
        self.width() * self.height() * if self == Shape::Color { 3 } else { 1 }
    }

    pub fn filters(self) -> String {
        let (w, h) = (self.width(), self.height());
        match self {
            Shape::Tiny => format!("scale={w}:{h}"),
            Shape::Jpeg => format!("scale=w={w}:h={h}:force_original_aspect_ratio=increase"),
            // The black of the bars is that of the video, 16: a cropped file has to look like one with bars.
            _ => {
                let black = if self == Shape::Color { "black" } else { "0x101010" };
                format!("scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:{black}")
            }
        }
    }

    pub fn formats(self) -> &'static str {
        match self {
            Shape::Color => "pix_fmts=bgr24",
            Shape::Jpeg => "pix_fmts=yuvj420p|yuvj422p|yuvj444p|yuv420p|yuv422p|yuv444p:color_ranges=pc",
            _ => "pix_fmts=gray",
        }
    }

    /// Pixels as the filters gave them.
    pub fn picture(self, pixels: Box<[u8]>) -> Picture {
        if self == Shape::Color { Picture::Sight(Sight::new(pixels)) } else { Picture::Grey(pixels) }
    }
}

/// `-ss start -t length -vf fps=...`; microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Window {
    pub start: i64,
    pub length: Option<i64>,
    pub fps: Ratio,
    pub shape: Shape,
}

/// Where a frame holds text: 160 x 88 cells of a picture of 640 x 352.
pub type TextMap = Arc<[bool]>;

/// Bytes of colour pictures that wait for the text model.
static WAITING: AtomicUsize = AtomicUsize::new(0);

pub fn waiting_colour() -> usize {
    WAITING.load(Ordering::Relaxed)
}

/// A colour picture, reduced to what the detectors ask of it. The pixels take 170 times as much memory as the rest, and only the text
/// model needs them: they go when it has seen them.
pub struct Sight {
    /// How evenly the levels are spread.
    pub entropy: f64,
    /// 64 x 36 grey points.
    pub small: Box<[u8]>,
    map: OnceLock<TextMap>,
    pixels: Mutex<Option<Arc<[u8]>>>,
}

impl Sight {
    pub fn new(pixels: Box<[u8]>) -> Sight {
        let small = tenth(&pixels, Shape::Color.width(), Shape::Color.height()).into();
        WAITING.fetch_add(pixels.len(), Ordering::Relaxed);
        Sight { entropy: entropy_of(&pixels), small, map: OnceLock::new(), pixels: Mutex::new(Some(pixels.into())) }
    }

    /// One whose text is known already.
    pub fn known(entropy: f64, small: Box<[u8]>, map: TextMap) -> Sight {
        Sight { entropy, small, map: OnceLock::from(map), pixels: Mutex::default() }
    }

    pub fn map(&self) -> Option<&TextMap> {
        self.map.get()
    }

    /// The pixels, for the text model.
    pub fn pixels(&self) -> Option<Arc<[u8]>> {
        lock(&self.pixels).clone()
    }

    /// Takes the scores of the text model. What stands where subtitles are does not count.
    pub fn read(&self, scores: &[f32]) {
        let _ = self.map.set(scores.iter().enumerate().map(|(k, &s)| s >= 0.9 && k < PICTURE * MAP.0).collect());
        self.empty();
    }

    fn empty(&self) {
        if let Some(pixels) = lock(&self.pixels).take() {
            WAITING.fetch_sub(pixels.len(), Ordering::Relaxed);
        }
    }
}

impl Drop for Sight {
    fn drop(&mut self) {
        self.empty();
    }
}

pub enum Picture {
    Grey(Box<[u8]>),
    Sight(Sight),
    /// On its way to JPEG.
    Frame(Frame),
    /// It should be there but cannot be decoded the quick way.
    Lost,
}

impl Picture {
    pub fn grey(&self) -> &[u8] {
        if let Picture::Grey(p) = self { p } else { &[] }
    }

    pub fn sight(&self) -> Option<&Sight> {
        if let Picture::Sight(s) = self { Some(s) } else { None }
    }
}

pub type Pictures = Vec<Arc<Picture>>;
