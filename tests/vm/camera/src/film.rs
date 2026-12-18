//! What the camera saw: each picture that differed from the one before it,
//! with the moment it was first seen.

use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};

use crate::picture::{Difference, Picture};

/// The screen changed at `at` to a picture of the film.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// Since QEMU was told to start.
    pub at: Duration,
    /// Which of the film's pictures. A picture that comes back, such as a
    /// blinking cursor's, is kept once.
    pub picture: usize,
}

#[derive(Debug, Default, Clone)]
pub struct Film {
    frames: Vec<Frame>,
    pictures: Vec<Arc<Picture>>,
    /// When the camera last looked.
    end: Duration,
}

/// What the screen should show at some point, by name.
#[derive(Debug, Clone)]
pub struct Expected {
    pub name: String,
    pub look: Look,
}

#[derive(Debug, Clone)]
pub enum Look {
    /// Exactly this picture.
    Picture(Arc<Picture>),
    /// One colour all over, at any size.
    Solid([u8; 3]),
}

/// The first frame that was none of the pictures it could have been.
#[derive(Debug, Clone)]
pub struct Mismatch {
    pub frame: Frame,
    /// What it could have been: the picture on screen before, and the next one.
    pub expected: Vec<String>,
    /// How it differs from the first of those, when that is a picture.
    pub difference: Option<Difference>,
    /// What it was.
    pub seen: String,
}

impl Film {
    /// The camera saw `picture` at `at`. Returns whether it was new.
    pub fn record(&mut self, at: Duration, picture: Picture) -> bool {
        self.end = at;
        if self.frames.last().is_some_and(|last| *self.pictures[last.picture] == picture) {
            return false;
        }
        let index = match self.pictures.iter().position(|known| **known == picture) {
            Some(index) => index,
            None => {
                self.pictures.push(Arc::new(picture));
                self.pictures.len() - 1
            }
        };
        self.frames.push(Frame { at, picture: index });
        true
    }

    /// The camera looked again at `at` and saw no change.
    pub fn still(&mut self, at: Duration) {
        self.end = at;
    }

    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    pub fn picture(&self, frame: &Frame) -> &Arc<Picture> {
        &self.pictures[frame.picture]
    }

    /// How many different pictures there were.
    pub fn pictures(&self) -> usize {
        self.pictures.len()
    }

    /// When the camera last looked.
    pub fn length(&self) -> Duration {
        self.end
    }

    /// What was on screen at `at`.
    pub fn at(&self, at: Duration) -> Option<&Frame> {
        self.frames.iter().rev().find(|frame| frame.at <= at)
    }

    /// The frames on screen at some moment from `start` to `end`: the one
    /// shown at `start`, and those that came after it until `end`.
    pub fn between(&self, start: Duration, end: Duration) -> &[Frame] {
        let first = self.frames.iter().rposition(|frame| frame.at <= start).unwrap_or(0);
        let last = self.frames.iter().rposition(|frame| frame.at <= end).map_or(first, |last| last.max(first));
        if self.frames.is_empty() { &[] } else { &self.frames[first..=last] }
    }

    /// Checks that the film shows the expected pictures in this order, each
    /// for as long as it likes, and fails at the first frame that is
    /// neither the picture before it nor the next one. A film that stops
    /// before the last picture fails too.
    pub fn expect(&self, script: &[Expected]) -> Result<(), Mismatch> {
        let mut current: Option<usize> = None;
        for frame in &self.frames {
            let picture = &self.pictures[frame.picture];
            let next = current.map_or(0, |current| current + 1);
            if current.is_some_and(|current| script[current].look.matches(picture)) {
                continue;
            }
            if next < script.len() && script[next].look.matches(picture) {
                current = Some(next);
                continue;
            }
            let candidates: Vec<&Expected> = current.into_iter().chain([next]).filter_map(|i| script.get(i)).collect();
            let difference = candidates.iter().find_map(|expected| match &expected.look {
                Look::Picture(wanted) => picture.compare(wanted),
                Look::Solid(_) => None,
            });
            return Err(Mismatch {
                frame: *frame,
                expected: candidates.iter().map(|expected| expected.name.clone()).collect(),
                difference,
                seen: picture.describe(),
            });
        }
        let reached = current.map_or(0, |current| current + 1);
        if reached < script.len() {
            return Err(Mismatch {
                frame: self.frames.last().copied().unwrap_or(Frame { at: self.end, picture: 0 }),
                expected: vec![script[reached].name.clone()],
                difference: None,
                seen: "the end of the film".to_owned(),
            });
        }
        Ok(())
    }

    /// One line a frame: when, which picture, and what it looks like.
    pub fn summary(&self) -> String {
        let mut lines = Vec::new();
        for frame in &self.frames {
            let picture = &self.pictures[frame.picture];
            lines.push(format!(
                "  {:>9.1} ms  picture {:>3}  {}x{}  {}",
                frame.at.as_secs_f64() * 1000.0,
                frame.picture,
                picture.width,
                picture.height,
                picture.describe()
            ));
        }
        lines.push(format!("  {:>9.1} ms  the end", self.end.as_secs_f64() * 1000.0));
        lines.join("\n")
    }

    /// Writes each picture as `NNN.png`, and the summary as `film.txt`.
    pub fn save(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        for (i, picture) in self.pictures.iter().enumerate() {
            picture.save(&dir.join(format!("{i:03}.png")))?;
        }
        fs::write(dir.join("film.txt"), self.summary() + "\n").context("writing film.txt")
    }
}

impl Look {
    pub fn matches(&self, picture: &Picture) -> bool {
        match self {
            Self::Picture(wanted) => **wanted == *picture,
            Self::Solid(colour) => picture.is_solid(*colour),
        }
    }
}

impl Expected {
    pub fn solid(name: &str, colour: [u8; 3]) -> Self {
        Self { name: name.to_owned(), look: Look::Solid(colour) }
    }

    pub fn picture(name: &str, picture: Arc<Picture>) -> Self {
        Self { name: name.to_owned(), look: Look::Picture(picture) }
    }
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let expected: Vec<String> = self.expected.iter().map(|name| format!("“{name}”")).collect();
        write!(
            f,
            "at {:.1} ms (picture {}) the screen shows {}, not {}",
            self.frame.at.as_secs_f64() * 1000.0,
            self.frame.picture,
            self.seen,
            expected.join(" or ")
        )?;
        if let Some(difference) = &self.difference {
            write!(f, ": {difference}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Mismatch {}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: [u8; 3] = [0, 0, 0];
    const LOGO: [u8; 3] = [200, 30, 30];
    const SPLASH: [u8; 3] = [255, 0, 255];

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn film(colours: &[(u64, [u8; 3])]) -> Film {
        let mut film = Film::default();
        for &(at, colour) in colours {
            film.record(ms(at), Picture::solid(4, 4, colour));
        }
        film
    }

    fn script() -> Vec<Expected> {
        vec![Expected::solid("black", BLACK), Expected::solid("the logo", LOGO), Expected::solid("the splash", SPLASH)]
    }

    #[test]
    fn keeps_only_changes_and_each_picture_once() {
        let film = film(&[(0, BLACK), (20, BLACK), (40, LOGO), (60, BLACK), (80, BLACK)]);
        assert_eq!(film.frames().len(), 3);
        assert_eq!(film.pictures(), 2);
        assert_eq!(film.frames()[2].picture, 0);
        assert_eq!(film.length(), ms(80));
        assert_eq!(film.at(ms(50)).unwrap().at, ms(40));
        assert_eq!(film.between(ms(45), ms(70)).len(), 2);
    }

    #[test]
    fn passes_the_expected_order() {
        assert!(film(&[(0, BLACK), (40, LOGO), (100, SPLASH)]).expect(&script()).is_ok());
    }

    #[test]
    fn reports_the_first_frame_that_differs() {
        let mismatch = film(&[(0, BLACK), (40, LOGO), (60, BLACK), (100, SPLASH)]).expect(&script()).unwrap_err();
        assert_eq!(mismatch.frame.at, ms(60));
        assert_eq!(mismatch.expected, ["the logo", "the splash"]);
        assert_eq!(mismatch.seen, "black");
        assert_eq!(
            mismatch.to_string(),
            "at 60.0 ms (picture 0) the screen shows black, not “the logo” or “the splash”"
        );
    }

    #[test]
    fn a_skipped_picture_is_a_mismatch() {
        let mismatch = film(&[(0, BLACK), (40, SPLASH)]).expect(&script()).unwrap_err();
        assert_eq!(mismatch.frame.at, ms(40));
    }

    #[test]
    fn a_film_that_stops_early_fails() {
        let mismatch = film(&[(0, BLACK), (40, LOGO)]).expect(&script()).unwrap_err();
        assert_eq!(mismatch.expected, ["the splash"]);
        assert_eq!(mismatch.seen, "the end of the film");
    }

    #[test]
    fn says_how_a_picture_differs() {
        let mut logo = Picture::solid(4, 4, BLACK);
        logo.rgb[0] = 255;
        let script = [Expected::picture("the logo", Arc::new(logo))];
        let mismatch = film(&[(0, BLACK)]).expect(&script).unwrap_err();
        assert_eq!(mismatch.difference.unwrap().pixels, 1);
    }
}
