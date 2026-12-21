use std::time::Duration;

use mlem_core::config::Loose;
use mlem_core::renderer::{OsRelease, Phase, Prompt, PromptKind, View};
use mlem_theme::{Before, Fonts as ThemeFonts, Frame, Monitor, Source, Theme, Windows, Xrgb};

use super::*;

/// No fonts: the renderer's own.
struct NoFonts;

impl Fonts for NoFonts {
    fn find(&self, _: &str) -> Option<(PathBuf, String)> {
        None
    }
}

const MONITOR: Monitor = Monitor { width: 800, height: 600, scale: 1.0, primary: true };

fn png(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
    let picture = image::RgbaImage::from_pixel(width, height, image::Rgba(colour));
    let mut bytes = Vec::new();
    picture.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
    bytes
}

fn folder(test: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("mlem-import-{test}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

fn write(folder: &Path, converted: &Converted) {
    for (path, bytes) in &converted.files {
        let target = folder.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, bytes).unwrap();
    }
}

/// A two-step theme with every picture it can have, in colours that can
/// be counted.
fn made_up(folder: &Path, plymouth: &str) -> PathBuf {
    let theme = folder.join("made-up");
    fs::create_dir_all(&theme).unwrap();
    for frame in 1..=4 {
        fs::write(theme.join(format!("throbber-{frame:04}.png")), png(40, 40, [255, 0, 0, 255])).unwrap();
        fs::write(theme.join(format!("animation-{frame:04}.png")), png(40, 40, [0, 255, 0, 255])).unwrap();
    }
    fs::write(theme.join("watermark.png"), png(100, 20, [0, 0, 255, 255])).unwrap();
    fs::write(theme.join("box.png"), png(300, 80, [40, 40, 40, 255])).unwrap();
    fs::write(theme.join("lock.png"), png(30, 30, [255, 255, 0, 255])).unwrap();
    fs::write(theme.join("entry.png"), png(200, 30, [200, 200, 200, 255])).unwrap();
    fs::write(theme.join("bullet.png"), png(10, 10, [255, 0, 255, 255])).unwrap();
    fs::write(theme.join("made-up.plymouth"), plymouth.replace("DIR", &theme.to_string_lossy())).unwrap();
    theme.join("made-up.plymouth")
}

const MADE_UP: &str = "[Plymouth Theme]\nName=Made up\nName[fr]=Inventé\nModuleName=two-step\n\n\
    [two-step]\n# a comment\nImageDir=DIR\nHorizontalAlignment=.5\nVerticalAlignment=.25\n\
    WatermarkHorizontalAlignment=0\nWatermarkVerticalAlignment=1\n\
    DialogVerticalAlignment=.75\nBackgroundStartColor=0x102030\nBackgroundEndColor=0x102030\n\
    ProgressBarForegroundColor=0x00ffff\nProgressBarBackgroundColor=0x01000000\nProgressBarWidth=200\n\
    Transition=merge-fade\nFancyNewKey=1\n\n\
    [boot-up]\nUseEndAnimation=false\n\n\
    [updates]\nUseProgressBar=true\nProgressBarShowPercentComplete=true\n_Title=Installing updates\n\
    SubTitle=Do not turn off\n";

fn prompt(length: u32) -> View {
    View {
        prompt: Some(Prompt {
            kind: PromptKind::Passphrase,
            message: "Please enter passphrase for disk root:".into(),
            target: "root".into(),
            length,
            shown: String::new(),
            failed: 0,
            checking: false,
            caps_lock: false,
            layout: String::new(),
            expires_at_ms: None,
            waiting: 0,
        }),
        ..View::default()
    }
}

/// What the theme shows on a black output, `ms` after its entry.
fn drawn(theme: &Theme, windows: &Windows, view: &View, ms: u64) -> Vec<Xrgb> {
    let before = Before { colour: [0, 0, 0], frame: Frame::new(MONITOR.width, MONITOR.height), picture: None };
    let mut pixels = before.frame.pixels.clone();
    let mut screen = theme.show(windows, MONITOR, before).unwrap();
    screen.update(view, Duration::ZERO);
    screen.skip_entry();
    windows.stop_time(Duration::from_millis(ms));
    screen.draw(&mut pixels, MONITOR.width as usize);
    pixels
}

fn count(pixels: &[Xrgb], [red, green, blue]: [u8; 3]) -> usize {
    pixels.iter().filter(|pixel| **pixel == Xrgb::new(red, green, blue)).count()
}

fn windows() -> Windows {
    ThemeFonts::built_in().install().unwrap();
    Windows::install().unwrap()
}

#[test]
fn a_file_of_plymouth_s_is_read() {
    let ini = Ini::parse("[a]\nX = 1\nX[fr]=2\n; no\n# no\n[b c]\nY=a=b\n");
    assert_eq!((ini.get("a", "X"), ini.get("b c", "Y"), ini.get("a", "X[fr]")), (Some("1"), Some("a=b"), None));
    assert_eq!(hex("0x07070b").map(colour_text).as_deref(), Some("\"#07070b\""));
    assert_eq!(hex("0xffffff80").map(colour_text).as_deref(), Some("\"#ffffff80\""));
    assert_eq!(hex("07070b"), None);
    let pango = |text| Pango::parse(text);
    assert_eq!(pango("Adwaita Sans Light 30"), Pango { family: "Adwaita Sans".into(), weight: 300, size_px: 40 });
    assert_eq!(pango("Inter Variable 12"), Pango { family: "Inter Variable".into(), weight: 400, size_px: 16 });
    assert_eq!(pango("monospace"), Pango { family: "monospace".into(), weight: 400, size_px: 16 });
}

#[test]
fn two_step_s_modes_have_its_defaults() {
    let ini =
        Ini::parse("[boot-up]\n[updates]\nUseProgressBar=true\n[shutdown]\nUseProgressBar=true\nUseAnimation=true\n");
    assert!(Mode::read(&ini, "boot-up").animation, "animated where there is no bar");
    assert!(!Mode::read(&ini, "updates").animation);
    assert!(Mode::read(&ini, "shutdown").animation);
    assert!(Mode::read(&ini, "reboot").animation, "a mode it does not have");
}

#[test]
fn a_made_up_theme_converts_and_runs() {
    let folder = folder("made-up");
    let file = made_up(&folder, MADE_UP);
    let converted = convert(&file, &NoFonts).unwrap();
    let notes = converted.notes.join("\n");
    for expected in ["end animation", "merge-fade", "FancyNewKey"] {
        assert!(notes.contains(expected), "{expected} in\n{notes}");
    }
    let names: Vec<&str> = converted.files.keys().map(String::as_str).collect();
    assert!(names.contains(&"throbber-0004.png") && !names.contains(&"animation-0001.png"), "{names:?}");
    let toml = String::from_utf8(converted.files["theme.toml"].clone()).unwrap();
    assert!(toml.contains("throbber = { files = \"throbber-*.png\", fps = 30, loop = true, size = 40 }"), "{toml}");
    assert!(toml.contains("bar-track = \"#01000000\""), "{toml}");
    let out = folder.join("out");
    write(&out, &converted);

    let windows = windows();
    let theme = Theme::load(Source::at_among(&out, &[]), &BTreeMap::new(), OsRelease::default()).unwrap();
    // At boot: the throbber, centred at a quarter of the height, and the
    // watermark at the bottom on the left.
    let boot = drawn(&theme, &windows, &View::default(), 100);
    assert_eq!(theme.problems(), []);
    assert!(count(&boot, [0x10, 0x20, 0x30]) > 400_000, "its background");
    assert_eq!(count(&boot, [255, 0, 0]), 40 * 40, "the throbber");
    let red = boot.iter().position(|pixel| *pixel == Xrgb::new(255, 0, 0)).unwrap() as u32;
    assert_eq!((red % 800, red / 800), (380, 130));
    assert_eq!(boot[(599 * 800) as usize], Xrgb::new(0, 0, 255), "the watermark");
    // A passphrase: the dialog in place of the throbber, a bullet for each
    // character.
    let asked = drawn(&theme, &windows, &prompt(5), 100);
    assert_eq!(count(&asked, [255, 0, 0]), 0);
    assert_eq!(count(&asked, [255, 0, 255]), 5 * 10 * 10, "five bullets");
    assert_eq!(count(&asked, [255, 255, 0]), 30 * 30, "the lock");
    // An update: its title, and the bar.
    let update = View { phase: Phase::Update, update_progress: 0.5, ..View::default() };
    let updating = drawn(&theme, &windows, &update, 100);
    // At y = 297.5: its edges are mixed with the background.
    let cyan: Vec<u32> = (0..800 * 600).filter(|at| updating[*at as usize] == Xrgb::new(0, 255, 255)).collect();
    let (left, right) = (cyan.iter().map(|at| at % 800).min(), cyan.iter().map(|at| at % 800).max());
    assert_eq!((left, right), (Some(300), Some(399)), "half of the bar, in the middle");
    assert_eq!(theme.problems(), []);
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_progress_animation_follows_progress() {
    let folder = folder("steps");
    let theme = folder.join("steps");
    fs::create_dir_all(&theme).unwrap();
    for (step, colour) in [(0, [255, 0, 0, 255]), (1, [0, 255, 0, 255]), (2, [0, 0, 255, 255])] {
        fs::write(theme.join(format!("progress-{step:02}.png")), png(20, 20, colour)).unwrap();
    }
    fs::write(theme.join("steps.plymouth"), "[Plymouth Theme]\nModuleName=two-step\n[two-step]\n").unwrap();
    let converted = convert(&theme.join("steps.plymouth"), &NoFonts).unwrap();
    let out = folder.join("out");
    write(&out, &converted);
    let windows = windows();
    let theme = Theme::load(Source::at_among(&out, &[]), &BTreeMap::new(), OsRelease::default()).unwrap();
    let half = View { progress: 0.5, progress_known: true, ..View::default() };
    assert_eq!(count(&drawn(&theme, &windows, &half, 100), [0, 255, 0]), 400, "the middle picture");
    assert_eq!(theme.problems(), []);
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn script_themes_are_refused() {
    let folder = folder("script");
    fs::write(folder.join("s.plymouth"), "[Plymouth Theme]\nModuleName=script\n").unwrap();
    assert!(convert(&folder.join("s.plymouth"), &NoFonts).unwrap_err().contains("by hand"));
    fs::remove_dir_all(&folder).unwrap();
}

/// Every two-step theme of this computer's Plymouth: Arch's own, and any
/// other that is installed (docs/development/milestones.md, M6).
#[test]
fn every_installed_two_step_theme_converts_and_runs() {
    let Ok(entries) = fs::read_dir(PLYMOUTH_THEMES) else {
        eprintln!("there is no Plymouth here, so nothing is tested");
        return;
    };
    let windows = windows();
    let folder = folder("installed");
    let mut converted_any = false;
    for entry in entries.flatten() {
        let Ok(file) = plymouth_file(&entry.path().to_string_lossy()) else { continue };
        let text = fs::read_to_string(&file).unwrap_or_default();
        if Ini::parse(&text).get("Plymouth Theme", "ModuleName") != Some("two-step") {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let converted = convert(&file, &NoFonts).unwrap_or_else(|e| panic!("{name}: {e}"));
        let out = folder.join(&name);
        write(&out, &converted);
        let given = BTreeMap::<String, Loose>::new();
        let theme = Theme::load(Source::at_among(&out, &[]), &given, OsRelease::default())
            .unwrap_or_else(|problems| panic!("{name}: {problems:#?}"));
        for view in [View::default(), prompt(8), View { phase: Phase::Update, ..View::default() }] {
            let pixels = drawn(&theme, &windows, &view, 500);
            assert!(pixels.iter().any(|pixel| *pixel != pixels[0]), "{name} draws nothing in {view:?}");
        }
        assert_eq!(theme.problems(), [], "{name}");
        converted_any = true;
    }
    fs::remove_dir_all(&folder).unwrap();
    // Ubuntu's runners have Plymouth with only its text themes, and a
    // `spinner` folder with nothing but Ubuntu's watermark in it: the theme
    // is another package. Upstream's spinner is a two-step theme on every
    // distribution, so with its file here, nothing converted means none was
    // recognised.
    let spinner = Path::new(PLYMOUTH_THEMES).join("spinner/spinner.plymouth").is_file();
    assert!(converted_any || !spinner, "spinner is installed, and no two-step theme was found");
    if !converted_any {
        eprintln!("Plymouth is here with no two-step theme, so nothing is tested");
    }
}
