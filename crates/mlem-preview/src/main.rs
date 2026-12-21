//! A theme in a window of the desktop, with a made-up boot, or a picture of
//! it in a file (docs/design/themes.md, "Previewing").
//!
//! It is drawn by the renderer's own code into a monitor that exists only
//! here, with no font but the theme's and Mlem's own, as in the initramfs:
//! a theme looks here as it will at boot, whatever the desktop has.

#![forbid(unsafe_code)]

mod boot;
mod desktop;
mod stage;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use mlem_core::config::{Loose, Problem, Severity};
use mlem_core::locale::Locale;
use mlem_theme::{Fonts, Monitor, Source, Theme, Windows};

use boot::{Moment, Play};
use stage::{Bridge, Stage};

/// Shows a Mlem theme in a window, and again whenever one of its files
/// changes, with a made-up boot whose prompt takes keys.
#[derive(Debug, Parser)]
#[command(version, after_help = desktop::KEYS)]
struct Arguments {
    /// The name of an installed theme, or a theme's folder
    #[arg(default_value = mlem_core::config::theme::DEFAULT)]
    theme: String,
    /// Set an option of the theme, as [theme_options] in mlem.toml does
    #[arg(short, long = "option", value_name = "NAME=VALUE", value_parser = option)]
    options: Vec<(String, Loose)>,
    /// Size of the monitor in pixels
    #[arg(long, value_name = "WIDTHxHEIGHT", default_value = "1920x1080", value_parser = size)]
    size: (u32, u32),
    /// How many pixels are one of the theme's own [default: as Catnip
    /// counts them, from the height]
    #[arg(long, value_parser = scale)]
    scale: Option<f32>,
    /// What the screen shows before the theme: "firmware" for the
    /// firmware's logo (root's to read), a picture's file, such as a Catnip
    /// theme's handoff picture, or a colour such as "#1e1e2e"
    #[arg(long, value_name = "WHAT", default_value = "#000000", value_parser = Bridge::parse)]
    bridge: Bridge,
    /// Show it in another language, such as fr, as far as it is translated
    #[arg(long, value_name = "NAME")]
    language: Option<String>,
    /// What the boot is in the middle of
    #[arg(long, value_enum, default_value_t = Moment::Prompt)]
    moment: Moment,
    /// Write one picture to this PNG file, without opening a window
    #[arg(long, value_name = "FILE")]
    screenshot: Option<PathBuf>,
    /// For --screenshot: milliseconds after the entry began
    #[arg(long, value_name = "MS", default_value_t = 3000)]
    at: u64,
}

/// `NAME=VALUE`: true and false, a number, or else a text.
fn option(text: &str) -> Result<(String, Loose), String> {
    let (name, value) = text.split_once('=').ok_or("expected NAME=VALUE")?;
    let value = match value {
        "true" => Loose::Truth(true),
        "false" => Loose::Truth(false),
        value => {
            value.parse::<f64>().ok().filter(|n| n.is_finite()).map_or(Loose::Text(value.to_owned()), Loose::Number)
        }
    };
    Ok((name.to_owned(), value))
}

fn size(text: &str) -> Result<(u32, u32), String> {
    let side = |text: &str| text.parse().ok().filter(|side| (100..=8192).contains(side));
    let sides = text.split_once('x').and_then(|(width, height)| Some((side(width)?, side(height)?)));
    sides.ok_or_else(|| "expected something like 1920x1080".to_owned())
}

fn scale(text: &str) -> Result<f32, String> {
    let scale = text.parse().ok().filter(|scale| (0.5..=4.0).contains(scale));
    scale.ok_or_else(|| "expected a number from 0.5 to 4".to_owned())
}

/// Catnip's logical pixels, which `mlemd` gives the theme unless
/// `display.scale` says otherwise (docs/design/rendering.md).
pub fn catnip_scale(height: u32) -> f32 {
    match height {
        0..=1200 => 1.0,
        1201..=1800 => 1.5,
        _ => 2.0,
    }
}

/// Says what is wrong with a theme. Returns whether any of it is an error.
fn report(problems: &[Problem]) -> bool {
    problems.iter().for_each(|problem| eprintln!("{problem}"));
    problems.iter().any(|problem| problem.severity == Severity::Error)
}

/// One picture, `at` after the entry began, with the time stepped as a
/// renderer's frames would step it.
fn screenshot(mut stage: Stage, play: &Play, windows: &Windows, at: Duration, file: &Path) -> Result<bool, String> {
    windows.stop_time(Duration::ZERO);
    let is_broken = report(&stage.load()?);
    stage.enter();
    let mut time = Duration::ZERO;
    loop {
        windows.stop_time(time);
        stage.draw(play.view(), time);
        if time >= at {
            break;
        }
        time = (time + Duration::from_millis(16)).min(at);
    }
    stage.save(file)?;
    Ok(!is_broken)
}

fn run(arguments: Arguments) -> Result<bool, String> {
    let source = Source::named_on_command_line(&arguments.theme)?;
    // The theme's fonts and Mlem's own, as the renderer has them: a font
    // added later is there after the previewer starts again.
    let (fonts, problems) = Theme::font_files(&source);
    report(&problems);
    Fonts::new(fonts).install().map_err(|e| e.to_string())?;
    let windows = Windows::install().map_err(|e| e.to_string())?;
    let (width, height) = arguments.size;
    let scale = arguments.scale.unwrap_or_else(|| catnip_scale(height));
    let monitor = Monitor { width, height, scale, primary: true };
    let options: BTreeMap<String, Loose> = arguments.options.into_iter().collect();
    let language = arguments.language.as_deref().map(Locale::from_name).unwrap_or_default();
    let stage = Stage::new(windows.clone(), arguments.theme, language, options, arguments.bridge, monitor);
    let play = Play::new(arguments.moment);
    match &arguments.screenshot {
        Some(file) => screenshot(stage, &play, &windows, Duration::from_millis(arguments.at), file),
        None => desktop::show(stage, play).map(|()| true),
    }
}

fn main() -> ExitCode {
    match run(Arguments::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("mlem-preview: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_arguments_are_consistent() {
        Arguments::command().debug_assert();
        assert_eq!((size("3840x2160"), size("1920"), size("1x1").is_ok()), (Ok((3840, 2160)), size("x"), false));
        assert_eq!((scale("1.5"), scale("NaN").is_ok()), (Ok(1.5), false));
        assert_eq!(option("size=40"), Ok(("size".to_owned(), Loose::Number(40.0))));
        assert_eq!(option("logo=a.png"), Ok(("logo".to_owned(), Loose::Text("a.png".to_owned()))));
        assert_eq!(option("spin=false"), Ok(("spin".to_owned(), Loose::Truth(false))));
        assert_eq!([catnip_scale(800), catnip_scale(1440), catnip_scale(2160)], [1.0, 1.5, 2.0]);
    }
}
