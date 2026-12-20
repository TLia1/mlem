//! A theme on the disk, and how Slint's compiler gets to it
//! (docs/design/rendering.md, "Loading a theme"). Mrrp's, without
//! translations.

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use mlem_core::config::theme::{DEFAULT, THEME_FILE, THEMES, ThemeFile};
use mlem_core::config::{Place, Problem, Severity, is_theme_name};
use slint_interpreter::{Compiler, ComponentDefinition, Diagnostic, DiagnosticLevel};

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

/// A theme before anything of it runs.
#[derive(Debug, Clone)]
pub struct Source {
    /// What it is called in `mlem.toml`.
    name: String,
    folder: PathBuf,
    file: ThemeFile,
    /// What is wrong with `theme.toml`.
    problems: Vec<Problem>,
}

impl Source {
    /// The theme that is part of the program.
    pub fn built_in() -> Self {
        let folder = PathBuf::from(BUILT_IN_FOLDER);
        let (file, problems) = ThemeFile::read(&folder.join(THEME_FILE), BUILT_IN_FILE);
        Self { name: DEFAULT.to_owned(), folder, file, problems }
    }

    /// The details view, as Mlem draws it for every theme but those that
    /// draw it themselves: it has no entry of its own.
    pub fn details() -> Self {
        let file = ThemeFile {
            entry: "details.slint".to_owned(),
            entry_transition: mlem_core::config::theme::Transition::Fade(0),
            ..ThemeFile::default()
        };
        Self { name: DETAILS_NAME.to_owned(), folder: PathBuf::from(BUILT_IN_FOLDER), file, problems: Vec::new() }
    }

    /// The theme of this name. Without a folder, the default one is the one
    /// that is built in.
    pub fn find(name: &str) -> Result<Self, String> {
        if !is_theme_name(name) {
            return Err(format!("{name:?} cannot be the name of a theme"));
        }
        let folder = THEMES.iter().map(|themes| Path::new(themes).join(name)).find(|folder| folder.is_dir());
        match folder {
            Some(folder) => Ok(Self::at(&folder).named(name)),
            None if name == DEFAULT => Ok(Self::built_in()),
            None => Err(format!("there is no theme called {name} in {}", THEMES.join(" or "))),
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

    /// The theme in this folder.
    pub fn at(folder: &Path) -> Self {
        let (file, problems) = ThemeFile::load(folder);
        let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into_owned();
        Self { name, folder: folder.to_owned(), file, problems }
    }

    /// The same, under another name: the renderer unpacks every theme into
    /// a folder of the same name.
    pub fn named(mut self, name: &str) -> Self {
        name.clone_into(&mut self.name);
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// None if it is the one that is built in.
    pub fn folder(&self) -> Option<&Path> {
        (!self.is_built_in()).then_some(&self.folder)
    }

    pub fn file(&self) -> &ThemeFile {
        &self.file
    }

    /// What is wrong with its `theme.toml`.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn is_built_in(&self) -> bool {
        self.folder == Path::new(BUILT_IN_FOLDER)
    }

    /// The file that it begins with.
    pub fn entry(&self) -> PathBuf {
        self.path(&self.file.entry)
    }

    /// A file that the theme names.
    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// Reads one of its files. The built-in theme has none besides its own two.
    pub(crate) fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        if self.is_built_in() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "the built-in theme has no files"));
        }
        fs::read(self.path(name))
    }

    /// The files of one of its folders, by their paths in the theme, sorted.
    pub(crate) fn list(&self, folder: &str) -> Vec<String> {
        let Some(root) = self.folder() else { return Vec::new() };
        let entries = fs::read_dir(if folder.is_empty() { root.to_owned() } else { root.join(folder) });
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
        let entry = &self.file.entry;
        let broken =
            |message: String| vec![Problem { file: self.path(entry), place: None, severity: Severity::Error, message }];
        if entry.contains(['"', '\\', '\n']) {
            return Err(broken("no theme can be in a file with such a name".to_owned()));
        }
        let mut compiler = Compiler::new();
        compiler.set_edition(self.file.edition);
        let ours = |name: &str| Path::new(BUILT_IN_FOLDER).join(name);
        let libraries = [("mlem", "mlem.slint"), ("mlem-widgets", "widgets.slint")];
        compiler.set_library_paths(HashMap::from(libraries.map(|(name, file)| (name.to_owned(), ours(file)))));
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
            Box::pin(std::future::ready(text))
        });
        // The theme's own component is the root: a wrapper that inherits from
        // it would hide its options (docs/development/milestones.md, M4).
        let root = format!("export {{ {COMPONENT} }} from \"{entry}\";\nexport {{ Mlem }} from \"@mlem\";\n");
        let root_file = self.path("mlem-root.slint");
        let result = at_once(compiler.build_from_source(root, root_file.clone()))
            .ok_or_else(|| broken("the compiler waits for something".to_owned()))?;
        let mut problems: Vec<Problem> = result.diagnostics().filter_map(|d| self.problem(&d, &root_file)).collect();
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
            _ => Some(Problem { file: self.path(&self.file.entry), place: None, severity, message }),
        }
    }

    /// Every `.slint` file in its folder.
    pub fn slint_files(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut folders: Vec<PathBuf> = self.folder().map(Path::to_owned).into_iter().collect();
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
        let mut problems = Vec::new();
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
