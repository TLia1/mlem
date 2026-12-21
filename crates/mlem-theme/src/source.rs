//! A theme on the disk, the themes it extends, and how Slint's compiler gets
//! to them (docs/design/rendering.md, "Loading a theme"). Mrrp's, with
//! Catnip's `extends`.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use mlem_core::config::theme::{DEFAULT, ENTRY_KEY, MOST_PARENTS, THEME_FILE, THEMES, ThemeFile};
use mlem_core::config::{Place, Problem, Severity, is_theme_name};
use mlem_core::locale::Locale;
use slint_interpreter::{Compiler, ComponentDefinition, Diagnostic, DiagnosticLevel};

use crate::words::{self, Words};

/// What `import ... from "@mlem"` and `"@mlem-widgets"` find.
const INTERFACE: &str = include_str!("../ui/mlem.slint");
const WIDGETS: &str = include_str!("../ui/widgets.slint");

/// The theme that is always there.
const BUILT_IN: &str = include_str!("../../../themes/default/theme.slint");
const BUILT_IN_FILE: &str = include_str!("../../../themes/default/theme.toml");

/// The details view that Mlem draws in the place of a theme.
const DETAILS: &str = include_str!("../ui/details.slint");

/// What the details view is called, as a theme.
pub const DETAILS_NAME: &str = "details";

/// Where these texts claim to be. No such folder exists.
const BUILT_IN_FOLDER: &str = "/mlem-built-in";

/// What a theme's entry file has to export.
pub const COMPONENT: &str = "Splash";

/// What the CPU renderer leaves out without a word, and what to do instead.
const NOT_DRAWN: [(&str, &str); 9] = [
    ("backdrop-blur", "a blurred picture, made by [images] in theme.toml"),
    ("transform-rotation", TRANSFORM),
    ("transform-scale", TRANSFORM),
    ("transform-scale-x", TRANSFORM),
    ("transform-scale-y", TRANSFORM),
    ("transform-origin", TRANSFORM),
    ("rotation-angle", TRANSFORM),
    ("rotation-origin-x", TRANSFORM),
    ("rotation-origin-y", TRANSFORM),
];
const TRANSFORM: &str = "position, size, colour, opacity or a Path";

/// A theme before anything of it runs: its folder, those of the themes it
/// extends, and what their `theme.toml` files say together
/// (docs/design/themes.md, "A theme on top of another").
#[derive(Debug, Clone)]
pub struct Source {
    /// What it is called in `mlem.toml`.
    name: String,
    /// Its own first, then the theme it extends, and so on.
    layers: Vec<Layer>,
    file: ThemeFile,
    /// What is wrong with `theme.toml` and the others.
    problems: Vec<Problem>,
    /// Why it cannot be used at all: a theme it extends is missing, or the
    /// chain goes round.
    unusable: Option<Problem>,
    /// The language of all that it says. Without one, nothing is translated.
    words: Rc<Words>,
}

/// One theme of a chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    /// The name `extends` gives it.
    pub name: String,
    /// [`BUILT_IN_FOLDER`] for the theme that is built in.
    pub folder: PathBuf,
}

impl Layer {
    pub fn is_built_in(&self) -> bool {
        self.folder == Path::new(BUILT_IN_FOLDER)
    }
}

impl Source {
    /// The theme that is part of the program.
    pub fn built_in() -> Self {
        let folder = PathBuf::from(BUILT_IN_FOLDER);
        let (file, problems) = ThemeFile::read(&folder.join(THEME_FILE), BUILT_IN_FILE);
        let layers = vec![Layer { name: DEFAULT.to_owned(), folder }];
        Self { name: DEFAULT.to_owned(), layers, file, problems, unusable: None, words: Rc::default() }
    }

    /// The details view, as Mlem draws it for every theme but those that
    /// draw it themselves: it has no entry of its own.
    pub fn details() -> Self {
        let file = ThemeFile {
            entry: "details.slint".to_owned(),
            entry_transition: mlem_core::config::theme::Transition::Fade(0),
            ..ThemeFile::default()
        };
        let layers = vec![Layer { name: DETAILS_NAME.to_owned(), folder: PathBuf::from(BUILT_IN_FOLDER) }];
        let words = Rc::default();
        Self { name: DETAILS_NAME.to_owned(), layers, file, problems: Vec::new(), unusable: None, words }
    }

    /// The theme of this name. Without a folder, the default one is the one
    /// that is built in.
    pub fn find(name: &str) -> Result<Self, String> {
        Self::find_among(name, &installed_places())
    }

    /// The theme of this name in one of `places`, the first that has it.
    pub fn find_among(name: &str, places: &[PathBuf]) -> Result<Self, String> {
        if !is_theme_name(name) {
            return Err(format!("{name:?} cannot be the name of a theme"));
        }
        match places.iter().map(|place| place.join(name)).find(|folder| folder.is_dir()) {
            Some(folder) => Ok(Self::at_among(&folder, places).named(name)),
            None if name == DEFAULT => Ok(Self::built_in()),
            None => {
                let places: Vec<String> = places.iter().map(|place| place.display().to_string()).collect();
                Err(format!("there is no theme called {name} in {}", places.join(" or ")))
            }
        }
    }

    /// The theme that somebody names on a command line: a folder if it looks
    /// like one, as for a program in a shell.
    pub fn named_on_command_line(text: &str) -> Result<Self, String> {
        if !text.contains('/') && text != "." {
            return Self::find(text);
        }
        let folder = Path::new(text).canonicalize().map_err(|e| format!("{text}: {e}"))?;
        if folder.is_dir() { Ok(Self::at(&folder)) } else { Err(format!("{text} is no folder")) }
    }

    /// The theme in this folder. The themes it extends are looked for beside
    /// it, then where themes are installed.
    pub fn at(folder: &Path) -> Self {
        Self::at_among(folder, &installed_places())
    }

    /// The same, with the themes it extends beside it or in `places`, in
    /// that order; in the order of `places` if it is in one of them.
    pub fn at_among(folder: &Path, places: &[PathBuf]) -> Self {
        let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into_owned();
        let mut places = places.to_vec();
        if let Some(beside) = folder.parent().filter(|beside| !places.iter().any(|place| place == beside)) {
            places.insert(0, beside.to_owned());
        }
        let mut layers = vec![Layer { name: name.clone(), folder: folder.to_owned() }];
        let mut texts = Vec::new();
        let mut problems = Vec::new();
        let mut unusable = None;
        loop {
            let layer = layers.last().expect("there is one");
            let file = layer.folder.join(THEME_FILE);
            let text = if layer.is_built_in() {
                BUILT_IN_FILE.to_owned()
            } else {
                match fs::read_to_string(&file) {
                    Ok(text) => text,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                    Err(e) => {
                        problems.push(Problem {
                            file: file.clone(),
                            place: None,
                            severity: Severity::Error,
                            message: e.to_string(),
                        });
                        String::new()
                    }
                }
            };
            let parent = ThemeFile::read(&file, &text).0.extends;
            texts.push((file.clone(), text));
            let Some(parent) = parent else { break };
            let wrong =
                |message: String| Some(Problem { file: file.clone(), place: None, severity: Severity::Error, message });
            if !is_theme_name(&parent) {
                unusable = wrong(format!("theme.extends: {parent:?} cannot be the name of a theme"));
                break;
            }
            if layers.iter().any(|layer| layer.name == parent) {
                let names: Vec<&str> = layers.iter().map(|layer| layer.name.as_str()).collect();
                unusable =
                    wrong(format!("theme.extends: {parent:?} makes a loop ({} -> {parent})", names.join(" -> ")));
                break;
            }
            if layers.len() > MOST_PARENTS {
                unusable = wrong(format!("theme.extends: more than {MOST_PARENTS} themes deep"));
                break;
            }
            let folder = places.iter().map(|place| place.join(&parent)).find(|folder| folder.is_dir());
            let folder = match folder {
                Some(folder) => folder,
                None if parent == DEFAULT => PathBuf::from(BUILT_IN_FOLDER),
                None => {
                    let places: Vec<String> = places.iter().map(|place| place.display().to_string()).collect();
                    unusable = wrong(format!("theme.extends: there is no theme {parent:?} in {}", places.join(" or ")));
                    break;
                }
            };
            layers.push(Layer { name: parent, folder });
        }
        let (file, read) = ThemeFile::layered(&texts);
        problems.extend(read);
        Self { name, layers, file, problems, unusable, words: Rc::default() }
    }

    /// The same theme in another language, as far as there are translations:
    /// its own, those of the themes it extends, then Mlem's.
    pub fn speaking(mut self, locale: &Locale) -> Self {
        self.words = Rc::new(Words::find(locale, &self.own_folders()));
        self
    }

    /// The translations that it has, and Mlem's own.
    pub fn words(&self) -> Rc<Words> {
        self.words.clone()
    }

    /// Its folder and those of the themes it extends, but not the one that
    /// is built in.
    pub fn own_folders(&self) -> Vec<PathBuf> {
        self.layers.iter().filter(|layer| !layer.is_built_in()).map(|layer| layer.folder.clone()).collect()
    }

    /// The same, under another name: the renderer unpacks every theme into
    /// a folder of the same name.
    pub fn named(mut self, name: &str) -> Self {
        name.clone_into(&mut self.name);
        if let Some(own) = self.layers.first_mut() {
            name.clone_into(&mut own.name);
        }
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// None if it is the one that is built in.
    pub fn folder(&self) -> Option<&Path> {
        (!self.is_built_in()).then_some(&self.layers[0].folder)
    }

    /// Its own folder, then those of the themes it extends.
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    pub fn file(&self) -> &ThemeFile {
        &self.file
    }

    /// What is wrong with its `theme.toml`, and those of the themes it
    /// extends, and why it cannot be used if it cannot.
    pub fn problems(&self) -> Vec<Problem> {
        self.unusable.iter().chain(&self.problems).cloned().collect()
    }

    /// Why it cannot be used at all, if it cannot.
    pub fn unusable(&self) -> Option<&Problem> {
        self.unusable.as_ref()
    }

    pub fn is_built_in(&self) -> bool {
        self.layers[0].is_built_in()
    }

    /// The file that it begins with.
    pub fn entry(&self) -> PathBuf {
        self.path_in(self.file.layer_of(ENTRY_KEY), &self.file.entry)
    }

    /// A file of its own folder.
    pub fn path(&self, name: &str) -> PathBuf {
        self.path_in(0, name)
    }

    /// A file in the folder of one of its layers. The furthest if there is
    /// no such layer.
    pub fn path_in(&self, layer: usize, name: &str) -> PathBuf {
        let layer = &self.layers[layer.min(self.layers.len() - 1)];
        layer.folder.join(name)
    }

    /// Reads a file of one of its layers. The built-in theme has none
    /// besides its own two.
    pub(crate) fn read(&self, layer: usize, name: &str) -> io::Result<Vec<u8>> {
        let path = self.path_in(layer, name);
        if path.starts_with(BUILT_IN_FOLDER) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "the built-in theme has no files"));
        }
        fs::read(path)
    }

    /// The files of one of the folders of a layer, by their paths in it,
    /// sorted.
    pub(crate) fn list(&self, layer: usize, folder: &str) -> Vec<String> {
        let root = self.path_in(layer, "");
        if root.starts_with(BUILT_IN_FOLDER) {
            return Vec::new();
        }
        let entries = fs::read_dir(if folder.is_empty() { root } else { root.join(folder) });
        let mut names: Vec<String> = entries
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .map(|name| if folder.is_empty() { name } else { format!("{folder}/{name}") })
            .collect();
        names.sort();
        names
    }

    /// Compiles it. Returns what the compiler has to say: without an error,
    /// those are warnings.
    pub(crate) fn compile(&self) -> Result<(ComponentDefinition, Vec<Problem>), Vec<Problem>> {
        if let Some(unusable) = &self.unusable {
            return Err(self.problems().into_iter().filter(|problem| problem == unusable).collect());
        }
        let entry = self.entry();
        let broken =
            |message: String| vec![Problem { file: entry.clone(), place: None, severity: Severity::Error, message }];
        let Some(entry_text) = entry.to_str().filter(|text| !text.contains(['"', '\\', '\n'])) else {
            return Err(broken("no theme can be in a file with such a name".to_owned()));
        };
        let mut compiler = Compiler::new();
        compiler.set_edition(self.file.edition);
        let ours = |name: &str| Path::new(BUILT_IN_FOLDER).join(name);
        let libraries = [("mlem", "mlem.slint"), ("mlem-widgets", "widgets.slint")];
        let mut libraries = HashMap::from(libraries.map(|(name, file)| (name.to_owned(), ours(file))));
        // `@rise/rise.slint` is a file of `rise`, which this theme extends.
        for layer in &self.layers[1..] {
            libraries.entry(layer.name.clone()).or_insert_with(|| layer.folder.clone());
        }
        compiler.set_library_paths(libraries);
        let words = self.words();
        compiler.set_file_loader(move |path| {
            let text = match built_in_file(path) {
                Some(text) if path.starts_with(BUILT_IN_FOLDER) => Some(Ok(text.to_owned())),
                _ if path.extension().is_some_and(|extension| extension == "slint") => match fs::read_to_string(path) {
                    Ok(text) => Some(Ok(text)),
                    // Slint looks in other places too, and has its own words
                    // for a file that is nowhere.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    Err(e) => Some(Err(e)),
                },
                _ => None,
            };
            Box::pin(std::future::ready(text.map(|text| text.map(|text| words.in_source(&text)))))
        });
        // The theme's own component is the root: a wrapper that inherits from
        // it would hide its options (docs/development/milestones.md, M4).
        let root = format!("export {{ {COMPONENT} }} from \"{entry_text}\";\nexport {{ Mlem }} from \"@mlem\";\n");
        let root_file = self.path("mlem-root.slint");
        let result = at_once(compiler.build_from_source(root, root_file.clone()))
            .ok_or_else(|| broken("the compiler waits for something".to_owned()))?;
        let mut problems: Vec<Problem> = result.diagnostics().filter_map(|d| self.problem(&d, &root_file)).collect();
        problems.extend_from_slice(self.words.problems());
        // The first one is why there are others.
        if problems.iter().any(|problem| problem.severity == Severity::Error) {
            problems.sort_by_key(|problem| problem.severity != Severity::Error);
            return Err(problems);
        }
        let definition = result.component(COMPONENT);
        let definition = definition.ok_or_else(|| broken(format!("there is no {COMPONENT} in it")))?;
        Ok((definition, problems))
    }

    fn problem(&self, diagnostic: &Diagnostic, root_file: &Path) -> Option<Problem> {
        let severity = match diagnostic.level() {
            DiagnosticLevel::Error => Severity::Error,
            DiagnosticLevel::Warning => Severity::Warning,
            _ => return None,
        };
        let message = diagnostic.message().lines().collect::<Vec<_>>().join(", ");
        match diagnostic.source_file() {
            Some(file) if file != root_file => {
                let (line, column) = diagnostic.line_column();
                Some(Problem { file: file.to_owned(), place: Some(Place { line, column }), severity, message })
            }
            // It only says that the theme has no such file or component.
            _ => Some(Problem { file: self.entry(), place: None, severity, message }),
        }
    }

    /// Every `.slint` file in its folder, and in those of the themes it
    /// extends.
    pub fn slint_files(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut folders = self.own_folders();
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                // Links are not followed, so this ends.
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => folders.push(entry.path()),
                    Ok(_) if entry.path().extension().is_some_and(|extension| extension == "slint") => {
                        found.push(entry.path());
                    }
                    _ => {}
                }
            }
        }
        found.sort();
        found
    }

    /// What will not look as it should: Slint says nothing about it.
    pub fn limits(&self) -> Vec<Problem> {
        let mut problems: Vec<Problem> =
            self.own_folders().iter().flat_map(|folder| words::problems_in(folder)).collect();
        for file in self.slint_files() {
            let text = fs::read_to_string(&file).unwrap_or_default();
            problems.extend(not_drawn(&text).map(|(place, name, instead)| Problem {
                file: file.clone(),
                place: Some(place),
                severity: Severity::Warning,
                message: format!("the CPU renderer does not draw {name}, use {instead} instead"),
            }));
        }
        problems
    }
}

/// Where themes are installed, as paths.
fn installed_places() -> Vec<PathBuf> {
    THEMES.iter().map(PathBuf::from).collect()
}

/// Every theme that is installed, by name.
pub fn installed() -> Vec<Source> {
    let mut names = vec![DEFAULT.to_owned()];
    for themes in THEMES {
        let folders = fs::read_dir(themes).into_iter().flatten().flatten().filter(|entry| entry.path().is_dir());
        names.extend(folders.filter_map(|entry| entry.file_name().into_string().ok()));
    }
    names.sort();
    names.dedup();
    names.iter().filter_map(|name| Source::find(name).ok()).collect()
}

/// Finds properties that the CPU renderer ignores. This knows no Slint, only
/// words outside of comments and strings.
fn not_drawn(text: &str) -> impl Iterator<Item = (Place, &'static str, &'static str)> {
    let code = without_comments(text);
    let found: Vec<_> = code
        .lines()
        .enumerate()
        .flat_map(|(line, code)| {
            words(code).filter_map(move |(column, word)| {
                let (name, instead) = NOT_DRAWN.iter().find(|(name, _)| *name == word)?;
                Some((Place { line: line + 1, column: code[..column].chars().count() + 1 }, *name, *instead))
            })
        })
        .collect();
    found.into_iter()
}

/// The same text, with spaces in place of comments and strings.
fn without_comments(text: &str) -> String {
    let mut code = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('/', Some('/')) => {
                code.push(' ');
                while let Some(c) = chars.next_if(|c| *c != '\n') {
                    code.push(blank(c));
                }
            }
            ('/', Some('*')) => {
                code.push(' ');
                let mut before = ' ';
                for c in chars.by_ref() {
                    code.push(blank(c));
                    if (before, c) == ('*', '/') {
                        break;
                    }
                    before = c;
                }
            }
            ('"', _) => {
                code.push(' ');
                let mut is_escaped = false;
                for c in chars.by_ref() {
                    code.push(blank(c));
                    if c == '"' && !is_escaped {
                        break;
                    }
                    is_escaped = c == '\\' && !is_escaped;
                }
            }
            _ => code.push(c),
        }
    }
    code
}

/// Slint's words, which may have a `-` in them, with their places.
fn words(code: &str) -> impl Iterator<Item = (usize, &str)> {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let parts = code.split(move |c| !is_part(c)).filter(|word| !word.is_empty());
    parts.map(move |word| (word.as_ptr() as usize - code.as_ptr() as usize, word))
}

fn built_in_file(path: &Path) -> Option<&'static str> {
    match path.file_name()?.to_str()? {
        "mlem.slint" => Some(INTERFACE),
        "widgets.slint" => Some(WIDGETS),
        "theme.slint" => Some(BUILT_IN),
        "details.slint" => Some(DETAILS),
        _ => None,
    }
}

/// The result of something that never waits: every file it asks for is there.
fn at_once<T>(future: impl Future<Output = T>) -> Option<T> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => Some(result),
        Poll::Pending => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_cpu_does_not_draw_is_found() {
        let text = concat!(
            "Rectangle { backdrop-blur: 3px; }\n// backdrop-blur\n/* transform-rotation\n */ Text {\n",
            "  text: \"rotation-angle \\\" rotation-angle\"; transform-rotation: 3deg; my-transform-scale: 1;\n}\n",
        );
        let found: Vec<_> = not_drawn(text).map(|(place, name, _)| (place.line, place.column, name)).collect();
        assert_eq!(found, [(1, 13, "backdrop-blur"), (5, 45, "transform-rotation")]);
    }

    #[test]
    fn the_bundled_themes_are_drawn_completely() {
        let themes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let mut count = 0;
        for entry in fs::read_dir(themes).unwrap() {
            let source = Source::at(&entry.unwrap().path());
            assert_eq!(source.problems(), [], "{}", source.name());
            assert_eq!(source.limits(), [], "{}", source.name());
            let (_, warnings) = source.compile().unwrap();
            assert_eq!(warnings, [], "{}", source.name());
            count += 1;
        }
        assert!(count >= 3);
        assert_eq!(Source::built_in().problems(), []);
        assert_eq!(Source::built_in().compile().unwrap().1, []);
    }

    #[test]
    fn a_name_is_no_way_out() {
        assert!(Source::find("../../etc").is_err());
        assert!(Source::find("no-such-theme").unwrap_err().contains("/etc/mlem/themes"));
        assert_eq!(Source::find(DEFAULT).unwrap().name(), DEFAULT);
    }
}
