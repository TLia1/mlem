//! `mlem import-plymouth`: a theme of Plymouth's two-step plugin becomes a
//! theme of Mlem's (docs/design/themes.md, "Porting a Plymouth theme").
//!
//! Its colours, places and pictures become options in `theme.toml`, its
//! modes the phases of a generated `theme.slint` that uses `@mlem-widgets`.
//! What two-step does that Mlem cannot is left out and said. Script themes
//! are programs, and are refused.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use mlem_core::config::{is_theme_name, quoted};

/// Where Plymouth's themes are.
pub const PLYMOUTH_THEMES: &str = "/usr/share/plymouth/themes";

/// Where a theme goes unless `--to` says otherwise.
const MLEM_THEMES: &str = "/etc/mlem/themes";

/// The template that every converted theme starts from.
const TEMPLATE: &str = include_str!("two-step.slint");

/// How fast Plymouth plays a sequence.
const FPS: u32 = 30;

/// What Plymouth itself has, where a theme says nothing: its default
/// gradient, as `configure` sets it, and two-step's own defaults.
const DEFAULT_TOP: u32 = 0x0073b3;
const DEFAULT_BOTTOM: u32 = 0x00457e;

/// A Plymouth theme's file: sections of keys. Translations of a key
/// (`Name[fr]`) are left out.
#[derive(Debug, Default)]
pub struct Ini {
    sections: BTreeMap<String, BTreeMap<String, String>>,
}

impl Ini {
    pub fn parse(text: &str) -> Self {
        let mut ini = Self::default();
        let mut section = String::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
                name.trim().clone_into(&mut section);
                continue;
            }
            let Some((key, value)) = line.split_once('=') else { continue };
            let key = key.trim();
            if key.contains('[') {
                continue;
            }
            ini.sections.entry(section.clone()).or_default().insert(key.to_owned(), value.trim().to_owned());
        }
        ini
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections.get(section)?.get(key).map(String::as_str)
    }

    fn has_section(&self, section: &str) -> bool {
        self.sections.contains_key(section)
    }

    /// The keys of a section, for what is not converted.
    fn keys(&self, section: &str) -> impl Iterator<Item = &str> {
        self.sections.get(section).into_iter().flat_map(|keys| keys.keys().map(String::as_str))
    }
}

/// What one of Plymouth's modes says, with two-step's defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mode {
    progress_bar: bool,
    animation: bool,
    firmware_background: bool,
    quiet: bool,
    percent: bool,
    title: String,
    subtitle: String,
}

impl Mode {
    fn read(ini: &Ini, section: &str) -> Self {
        let truth = |key| ini.get(section, key).is_some_and(|value| value.eq_ignore_ascii_case("true"));
        let progress_bar = truth("UseProgressBar");
        // For older themes, two-step animates where it shows no bar.
        let animation = match ini.get(section, "UseAnimation") {
            Some(value) => value.eq_ignore_ascii_case("true"),
            None => !progress_bar,
        };
        let text = |key: &str| {
            let translated = format!("_{key}");
            ini.get(section, &translated).or_else(|| ini.get(section, key)).unwrap_or_default().to_owned()
        };
        Self {
            progress_bar,
            animation,
            firmware_background: truth("UseFirmwareBackground"),
            quiet: truth("SuppressMessages"),
            percent: truth("ProgressBarShowPercentComplete"),
            title: text("Title"),
            subtitle: text("SubTitle"),
        }
    }

    fn slint(&self) -> String {
        let text =
            |text: &str| if text.is_empty() { "\"\"".to_owned() } else { format!("@tr({})", slint_string(text)) };
        format!(
            "{{ progress-bar: {}, animation: {}, firmware-background: {}, quiet: {}, percent: {}, title: {}, subtitle: {} }}",
            self.progress_bar,
            self.animation,
            self.firmware_background,
            self.quiet,
            self.percent,
            text(&self.title),
            text(&self.subtitle),
        )
    }
}

/// Mlem's phases, and the mode of Plymouth's that each takes. `--updates`,
/// `--system-upgrade` and `--system-reset` are all Mlem's update phase.
const PHASES: [(&str, &str); 5] = [
    ("boot", "boot-up"),
    ("shutdown", "shutdown"),
    ("reboot", "reboot"),
    ("update", "updates"),
    ("firmware-update", "firmware-upgrade"),
];

/// The pictures that two-step reads by name, and the option each becomes.
const PICTURES: [(&str, &str); 12] = [
    ("background-tile.png", "background-tile"),
    ("background.png", "background-picture"),
    ("watermark.png", "watermark"),
    ("header-image.png", "header"),
    ("corner-image.png", "corner"),
    ("bgrt-fallback.png", "firmware-fallback"),
    ("box.png", "box"),
    ("lock.png", "lock"),
    ("entry.png", "entry"),
    ("bullet.png", "bullet"),
    ("capslock.png", "caps-lock"),
    ("keyboard.png", "keyboard"),
];

/// two-step's keys that become options, with how.
const ALIGNMENTS: [(&str, &str); 10] = [
    ("HorizontalAlignment", "animation-x"),
    ("VerticalAlignment", "animation-y"),
    ("WatermarkHorizontalAlignment", "watermark-x"),
    ("WatermarkVerticalAlignment", "watermark-y"),
    ("DialogHorizontalAlignment", "dialog-x"),
    ("DialogVerticalAlignment", "dialog-y"),
    ("TitleHorizontalAlignment", "title-x"),
    ("TitleVerticalAlignment", "title-y"),
    ("ProgressBarHorizontalAlignment", "bar-x"),
    ("ProgressBarVerticalAlignment", "bar-y"),
];

/// Keys of `[two-step]` that are read; the others are said.
const KNOWN: [&str; 27] = [
    "ImageDir",
    "HorizontalAlignment",
    "VerticalAlignment",
    "WatermarkHorizontalAlignment",
    "WatermarkVerticalAlignment",
    "DialogHorizontalAlignment",
    "DialogVerticalAlignment",
    "TitleHorizontalAlignment",
    "TitleVerticalAlignment",
    "ProgressBarHorizontalAlignment",
    "ProgressBarVerticalAlignment",
    "ProgressBarWidth",
    "ProgressBarHeight",
    "ProgressBarBackgroundColor",
    "ProgressBarForegroundColor",
    "BackgroundStartColor",
    "BackgroundEndColor",
    "ScaleBackgroundImage",
    "MessageBelowAnimation",
    "DialogClearsFirmwareBackground",
    "Font",
    "TitleFont",
    "MonospaceFont",
    "Transition",
    "TransitionDuration",
    "ConsoleLogBackgroundColor",
    "ConsoleLogTextColor",
];

/// A converted theme: its files, by their paths in its folder, and what
/// could not be converted.
#[derive(Debug, Default)]
pub struct Converted {
    pub files: BTreeMap<String, Vec<u8>>,
    pub notes: Vec<String>,
}

/// Finds a font file for a family, as Plymouth's hook does.
pub trait Fonts {
    /// The file and the family it declares, for a Pango family name.
    fn find(&self, family: &str) -> Option<(PathBuf, String)>;
}

/// fontconfig's `fc-match`, which Plymouth's mkinitcpio hook uses too.
pub struct FcMatch;

impl Fonts for FcMatch {
    fn find(&self, family: &str) -> Option<(PathBuf, String)> {
        let output = Command::new("fc-match").args(["--format=%{file}\n%{family[0]}", family]).output().ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        let (file, family) = text.split_once('\n')?;
        output.status.success().then(|| (PathBuf::from(file), family.to_owned()))
    }
}

/// The `.plymouth` file of a theme, named as on Plymouth's command line or
/// as a folder or file.
pub fn plymouth_file(theme: &str) -> Result<PathBuf, String> {
    let path =
        if theme.contains('/') || theme == "." { PathBuf::from(theme) } else { Path::new(PLYMOUTH_THEMES).join(theme) };
    if path.is_file() {
        return Ok(path);
    }
    if path.is_dir() {
        let named = path.join(format!("{}.plymouth", path.file_name().unwrap_or_default().to_string_lossy()));
        if named.is_file() {
            return Ok(named);
        }
        let mut found: Vec<PathBuf> = fs::read_dir(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .flatten()
            .map(|entry| entry.path())
            .filter(|file| file.extension().is_some_and(|extension| extension == "plymouth"))
            .collect();
        found.sort();
        return found.into_iter().next().ok_or_else(|| format!("{} has no .plymouth file", path.display()));
    }
    Err(format!("there is no Plymouth theme {theme}: neither a folder nor a .plymouth file"))
}

/// Converts the theme whose `.plymouth` file is `file`.
pub fn convert(file: &Path, fonts: &dyn Fonts) -> Result<Converted, String> {
    let text = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let ini = Ini::parse(&text);
    let module = ini.get("Plymouth Theme", "ModuleName").unwrap_or_default();
    match module {
        "two-step" => {}
        "script" => {
            return Err(format!(
                "{} is a script theme: a program in Plymouth's own language, which has to be ported by hand",
                file.display()
            ));
        }
        other => {
            return Err(format!("{} uses Plymouth's {other:?} plugin: only two-step themes convert", file.display()));
        }
    }
    let mut converted = Converted::default();
    let notes = &mut converted.notes;
    let name = ini.get("Plymouth Theme", "Name").unwrap_or("Plymouth theme").to_owned();
    let folder = file.parent().unwrap_or(Path::new("."));
    let images = match ini.get("two-step", "ImageDir") {
        Some(dir) if Path::new(dir).is_dir() => PathBuf::from(dir),
        Some(dir) => {
            notes.push(format!("ImageDir {dir} is no folder: the pictures are looked for beside the theme's file"));
            folder.to_owned()
        }
        None => folder.to_owned(),
    };
    let listed: Vec<String> = {
        let mut names: Vec<String> = fs::read_dir(&images)
            .map_err(|e| format!("{}: {e}", images.display()))?
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".png"))
            .collect();
        names.sort();
        names
    };

    let mut defaults: Vec<(String, String)> = Vec::new();
    let mut recipes: Vec<(String, String)> = Vec::new();
    let mut set = |name: &str, value: String| defaults.push((name.to_owned(), value));

    // The background.
    let colour = |key: &str, default: u32| ini.get("two-step", key).and_then(hex).unwrap_or(default);
    set("background-top", colour_text(colour("BackgroundStartColor", DEFAULT_TOP)));
    set("background-bottom", colour_text(colour("BackgroundEndColor", DEFAULT_BOTTOM)));
    let truth = |key| ini.get("two-step", key).is_some_and(|value| value.eq_ignore_ascii_case("true"));
    for (key, option) in ALIGNMENTS {
        if let Some(value) = ini.get("two-step", key).and_then(|value| value.parse::<f64>().ok()) {
            set(option, number(value));
        }
    }
    if truth("MessageBelowAnimation") {
        set("message-below-animation", "true".to_owned());
    }
    if truth("DialogClearsFirmwareBackground") {
        set("dialog-clears-firmware-background", "true".to_owned());
    }
    // The bar: its colours may have alpha, as 0xRRGGBBAA.
    if let Some(track) = ini.get("two-step", "ProgressBarBackgroundColor").and_then(hex) {
        set("bar-track", colour_text(track));
    }
    if let Some(ink) = ini.get("two-step", "ProgressBarForegroundColor").and_then(hex) {
        set("bar-ink", colour_text(ink));
    }
    for (key, option) in [("ProgressBarWidth", "bar-width"), ("ProgressBarHeight", "bar-height")] {
        if let Some(value) = ini.get("two-step", key).and_then(|value| value.parse::<u32>().ok()) {
            set(option, value.to_string());
        }
    }

    // The pictures, each prepared for the output's scale at its own size.
    for (picture, option) in PICTURES {
        if !listed.iter().any(|name| name == picture) {
            continue;
        }
        let path = images.join(picture);
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let Ok((width, height)) = dimensions(&bytes) else {
            notes.push(format!("{picture} is no picture that Mlem can read: left out"));
            continue;
        };
        let recipe = if option == "background-picture" && truth("ScaleBackgroundImage") {
            "{ fit = \"cover\" }".to_owned()
        } else {
            format!("{{ size = {} }}", width.max(height))
        };
        recipes.push((option.to_owned(), recipe));
        set(option, quoted(picture));
        converted.files.insert(picture.to_owned(), bytes);
    }
    if listed.iter().any(|name| name == "background.png") && listed.iter().any(|name| name == "background-tile.png") {
        notes.push("background.png is not drawn: two-step tiles background-tile.png in its place".to_owned());
    }

    // The animations.
    let sequence = |prefix: &str| -> Vec<&String> { listed.iter().filter(|name| name.starts_with(prefix)).collect() };
    let throbber = sequence("throbber-");
    let steps = sequence("progress-");
    let end = sequence("animation-");
    let mut sequences = Vec::new();
    if steps.is_empty() {
        if !throbber.is_empty() {
            sequences.push(("throbber", "throbber-*.png", true, &throbber));
        }
        if !end.is_empty() {
            notes.push(format!(
                "the end animation, animation-*.png, is left out: Mlem has no farewell yet ({})",
                pictures(end.len())
            ));
        }
    } else {
        sequences.push(("steps", "progress-*.png", false, &steps));
        let compat = if end.is_empty() { &throbber } else { &end };
        if !compat.is_empty() {
            notes.push(format!("the end animation is left out: Mlem has no farewell yet ({})", pictures(compat.len())));
        }
    }
    let mut sequence_lines = Vec::new();
    for (option, pattern, looping, files) in sequences {
        let mut longest = 0;
        for name in files {
            let path = images.join(name);
            let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if let Ok((width, height)) = dimensions(&bytes) {
                longest = longest.max(width.max(height));
            }
            converted.files.insert((*name).clone(), bytes);
        }
        sequence_lines.push(format!(
            "{option} = {{ files = {}, fps = {FPS}, loop = {looping}, size = {longest} }}",
            quoted(pattern)
        ));
    }
    for name in ["startup-animation-", "shutdown-animation-", "keymap-render.png", "emblem-warning.png"] {
        if listed.iter().any(|listed| listed.starts_with(name)) {
            notes.push(format!("{name}… is left out: Mlem draws that its own way, or not at all"));
        }
    }

    // The fonts: their files go along, as Plymouth's hook copies them.
    let mut font_files = Vec::new();
    for (key, family_option, weight_option, size_option) in
        [("Font", "font", "font-weight", "font-size"), ("TitleFont", "title-font", "title-weight", "title-size")]
    {
        let Some(description) = ini.get("two-step", key) else { continue };
        let pango = Pango::parse(description);
        set(size_option, number(f64::from(pango.size_px)));
        if pango.weight != 400 {
            set(weight_option, pango.weight.to_string());
        }
        match fonts.find(&pango.family) {
            Some((path, family)) => {
                let file_name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let inside = format!("fonts/{file_name}");
                if !converted.files.contains_key(&inside) {
                    match fs::read(&path) {
                        Ok(bytes) => {
                            converted.files.insert(inside.clone(), bytes);
                            font_files.push(inside);
                        }
                        Err(e) => {
                            notes.push(format!("{key}: {}: {e}: the renderer's own font is used", path.display()))
                        }
                    }
                }
                set(family_option, quoted(&family));
            }
            None => notes.push(format!("{key}: no file for {:?}: the renderer's own font is used", pango.family)),
        }
    }
    if let Some(transition) = ini.get("two-step", "Transition").filter(|transition| *transition != "none") {
        notes.push(format!("Transition {transition} is left out: it is between the animation and the end animation"));
    }
    for key in ini.keys("two-step").filter(|key| !KNOWN.contains(key)) {
        notes.push(format!("[two-step] {key} is not converted"));
    }
    for key in ["ConsoleLogBackgroundColor", "ConsoleLogTextColor", "MonospaceFont"] {
        if ini.get("two-step", key).is_some() {
            notes.push(format!("{key} is left out: Mlem's details view has options of its own"));
        }
    }

    // The modes.
    let mut modes = String::new();
    for (phase, section) in PHASES {
        let mode = Mode::read(&ini, section);
        let _ = writeln!(modes, "    out property <Mode> {phase}: {};", mode.slint());
    }
    for section in ["system-upgrade", "system-reset"] {
        if ini.has_section(section) && Mode::read(&ini, section) != Mode::read(&ini, "updates") {
            notes.push(format!("[{section}] is drawn as [updates]: Mlem has one phase for them"));
        }
    }
    let firmware = PHASES.iter().any(|(_, section)| Mode::read(&ini, section).firmware_background);

    let about = format!("Converted from Plymouth's two-step theme {:?} by `mlem import-plymouth`.", name);
    let slint = TEMPLATE.replace("{{ABOUT}}", &about).replace("{{MODES}}", modes.trim_end());
    converted.files.insert("theme.slint".to_owned(), slint.into_bytes());

    let mut toml = String::new();
    let _ = writeln!(toml, "# {about}");
    let _ = writeln!(toml, "# From {}.\n", file.display());
    let _ = writeln!(toml, "[theme]\nname = {}\napi = 1\nslint = \"1.19\"\nentry = \"theme.slint\"\n", quoted(&name));
    let _ = writeln!(toml, "[defaults]");
    for (option, value) in &defaults {
        let _ = writeln!(toml, "{option} = {value}");
    }
    if !recipes.is_empty() {
        let _ = writeln!(toml, "\n[images]");
        for (option, recipe) in &recipes {
            let _ = writeln!(toml, "{option} = {recipe}");
        }
    }
    if !sequence_lines.is_empty() {
        let _ = writeln!(toml, "\n[sequences]\n{}", sequence_lines.join("\n"));
    }
    if !font_files.is_empty() {
        let list: Vec<String> = font_files.iter().map(|file| quoted(file)).collect();
        let _ = writeln!(toml, "\n[fonts]\nfiles = [{}]", list.join(", "));
    }
    // The firmware's logo stays where it is: the theme comes in around it.
    let entry = if firmware { "own" } else { "fade 400ms" };
    let _ = writeln!(toml, "\n[transitions]\nentry = \"{entry}\"");
    converted.files.insert("theme.toml".to_owned(), toml.into_bytes());
    Ok(converted)
}

fn pictures(count: usize) -> String {
    if count == 1 { "1 picture".to_owned() } else { format!("{count} pictures") }
}

/// A font as Pango describes it: `Adwaita Sans Light 30`.
#[derive(Debug, PartialEq, Eq)]
struct Pango {
    family: String,
    weight: u32,
    size_px: u32,
}

impl Pango {
    fn parse(description: &str) -> Self {
        let mut words: Vec<&str> = description.split_whitespace().collect();
        let size = words.last().and_then(|word| word.parse::<f64>().ok());
        if size.is_some() {
            words.pop();
        }
        let mut weight = 400;
        while let Some(word) = words.last() {
            let Some(found) = WEIGHTS.iter().find(|(name, _)| name.eq_ignore_ascii_case(word)) else { break };
            weight = found.1;
            words.pop();
        }
        // Points, at Plymouth's 96 dots an inch.
        let size_px = (size.unwrap_or(12.0) * 96.0 / 72.0).round() as u32;
        let family = if words.is_empty() { "Sans".to_owned() } else { words.join(" ") };
        Self { family, weight, size_px }
    }
}

const WEIGHTS: [(&str, u32); 11] = [
    ("Thin", 100),
    ("Ultra-Light", 200),
    ("ExtraLight", 200),
    ("Light", 300),
    ("Book", 400),
    ("Regular", 400),
    ("Medium", 500),
    ("SemiBold", 600),
    ("Bold", 700),
    ("ExtraBold", 800),
    ("Black", 900),
];

/// `0x07070b`, or with alpha `0xffffffff`: an RGB value when its top byte
/// is 0, else RRGGBBAA, as Plymouth reads it.
fn hex(text: &str) -> Option<u32> {
    let digits = text.trim().strip_prefix("0x").or_else(|| text.trim().strip_prefix("0X"))?;
    u32::from_str_radix(digits, 16).ok()
}

fn colour_text(value: u32) -> String {
    if value <= 0xff_ffff { format!("\"#{value:06x}\"") } else { format!("\"#{value:08x}\"") }
}

fn number(value: f64) -> String {
    let text = format!("{value}");
    if text.contains('.') { text } else { format!("{text}.0") }
}

/// A Slint string, quoted.
fn slint_string(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '{' => quoted.push_str("\\{"),
            '}' => quoted.push_str("\\}"),
            '\n' => quoted.push_str("\\n"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// The size of a PNG, from its header.
fn dimensions(bytes: &[u8]) -> Result<(u32, u32), ()> {
    let header = bytes.get(..24).ok_or(())?;
    if header[..8] != *b"\x89PNG\r\n\x1a\n" || header[12..16] != *b"IHDR" {
        return Err(());
    }
    let at = |offset: usize| u32::from_be_bytes(header[offset..offset + 4].try_into().expect("four bytes"));
    Ok((at(16), at(20)))
}

/// `mlem import-plymouth THEME`: writes the converted theme into `to`, or
/// into /etc/mlem/themes under the theme's folder's name.
pub fn run(theme: &str, to: Option<PathBuf>, force: bool) -> ExitCode {
    let result = (|| {
        let file = plymouth_file(theme)?;
        let converted = convert(&file, &FcMatch)?;
        let name = file.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
        let folder = match to {
            Some(to) => to,
            None if is_theme_name(&name) => Path::new(MLEM_THEMES).join(&name),
            None => return Err(format!("{name:?} cannot be the name of a theme: say where it goes with --to")),
        };
        if folder.exists() && !force {
            return Err(format!("{} is there already: --force replaces it", folder.display()));
        }
        if force && folder.join("theme.toml").is_file() {
            fs::remove_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        for (path, bytes) in &converted.files {
            let target = folder.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            fs::write(&target, bytes).map_err(|e| format!("{}: {e}", target.display()))?;
        }
        Ok((file, folder, converted.notes))
    })();
    match result {
        Ok((file, folder, notes)) => {
            for note in &notes {
                eprintln!("mlem import-plymouth: {note}");
            }
            eprintln!("mlem import-plymouth: {} is now {}", file.display(), folder.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("mlem import-plymouth: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
