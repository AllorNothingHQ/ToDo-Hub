//! Where the widget's window goes, with several screens and after one has gone.

/// Size of a new widget, in logical pixels.
pub const WIDTH: f64 = 340.0;
pub const HEIGHT: f64 = 560.0;
const MIN_WIDTH: f64 = 260.0;
const MIN_HEIGHT: f64 = 240.0;
/// Distance from the screen's corner the first time.
const MARGIN: f64 = 16.0;
/// This much of the window's top has to be on a screen for it to be left there.
const HOLD: i64 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    /// Without the taskbar, in physical pixels.
    pub work: Rect,
    pub scale: f64,
}

/// What is kept: the corner in physical pixels, the size in logical ones, so that it looks the
/// same size at another scaling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    pub width: f64,
    pub height: f64,
}

impl Place {
    pub fn code(&self) -> String {
        format!("{},{},{},{}", self.x, self.y, self.width, self.height)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split(',');
        let place = Self {
            x: parts.next()?.parse().ok()?,
            y: parts.next()?.parse().ok()?,
            width: parts.next()?.parse().ok()?,
            height: parts.next()?.parse().ok()?,
        };
        (parts.next().is_none() && place.width.is_finite() && place.height.is_finite())
            .then_some(place)
    }
}

fn pixels(logical: f64, scale: f64) -> u32 {
    (logical * scale).round() as u32
}

/// Where the person moved the window to, if they did. `put` is where the program put it itself,
/// for example because its screen is gone: that must not replace the kept place.
pub fn moved_to(now: Place, put: &mut Option<Place>) -> Option<Place> {
    if *put == Some(now) {
        return None;
    }
    *put = None;
    Some(now)
}

/// The window's rectangle: where it was if that is still in view, else in view again. `screens`
/// has the main screen first.
pub fn place(saved: Option<Place>, screens: &[Screen]) -> Rect {
    let width = saved.map_or(WIDTH, |p| p.width.max(MIN_WIDTH));
    let height = saved.map_or(HEIGHT, |p| p.height.max(MIN_HEIGHT));
    let held = saved.and_then(|saved| {
        screens.iter().find(|screen| {
            let w = screen.work;
            let right = i64::from(saved.x) + i64::from(pixels(width, screen.scale));
            let across =
                right.min(i64::from(w.x) + i64::from(w.width)) - i64::from(saved.x.max(w.x));
            let top = i64::from(saved.y);
            across >= HOLD
                && top >= i64::from(w.y) - HOLD
                && top <= i64::from(w.y) + i64::from(w.height) - HOLD
        })
    });
    let Some(screen) = held.or_else(|| screens.first()) else {
        return Rect {
            x: 0,
            y: 0,
            width: pixels(width, 1.0),
            height: pixels(height, 1.0),
        };
    };
    let w = screen.work;
    let width = pixels(width, screen.scale).min(w.width);
    let height = pixels(height, screen.scale).min(w.height);
    let margin = pixels(MARGIN, screen.scale) as i32;
    let right = w.x + (w.width - width) as i32;
    let bottom = w.y + (w.height - height) as i32;
    let (x, y) = match saved.filter(|_| held.is_some()) {
        Some(saved) => (saved.x, saved.y),
        None => (right - margin, w.y + margin),
    };
    Rect {
        x: x.clamp(w.x, right),
        y: y.clamp(w.y, bottom),
        width,
        height,
    }
}
