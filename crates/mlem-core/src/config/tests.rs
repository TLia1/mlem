use proptest::prelude::*;

use super::*;

fn read(text: &str) -> (Config, Vec<String>) {
    let mut config = Config::default();
    let problems = config.apply(Path::new("/etc/mlem/mlem.toml"), text);
    (config, problems.iter().map(ToString::to_string).collect())
}

/// Nothing in it is as it is by default. Without `..`, so that whoever
/// adds a setting has to add it here and, for the test below to pass, to
/// `packaging/mlem.toml`.
fn another_config() -> Config {
    Config {
        splash: Splash { theme: "penumbra".to_owned(), details: true, show_after: 2 },
        theme_options: BTreeMap::from([
            ("accent".to_owned(), Loose::Text("#cba6f7".to_owned())),
            ("speed".to_owned(), Loose::Number(1.5)),
            ("stars".to_owned(), Loose::List(vec![Loose::Truth(true), Loose::Number(3.0)])),
            ("logo".to_owned(), Loose::Table(BTreeMap::from([("file".to_owned(), Loose::Text("a \"b\"".to_owned()))]))),
        ]),
        display: Display { gpu_wait: 5, scale: Scale::Fixed(1.5), light_dark_outputs: false },
        unlock: Unlock {
            feedback: Feedback::None,
            layouts: vec!["fr".to_owned(), "us".to_owned()],
            show_layout: ShowLayout::Always,
        },
        handoff: Handoff { catnip: false, firmware_logo: false, record: false },
        shutdown: Shutdown { enable: false },
        plain: Plain { background: Rgb(0x10, 0x20, 0x30), text: Rgb(0xff, 0xee, 0xdd) },
    }
}

#[test]
fn the_documented_defaults_are_the_real_ones() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/mlem.toml");
    let text = std::fs::read_to_string(file).unwrap();
    let mut config = another_config();
    // Every key but the theme's options is there, with its default.
    config.theme_options.clear();
    assert_eq!(config.apply(Path::new(file), &text), []);
    assert_eq!(config, Config::default());

    // What is commented out as an example is right too.
    let text: String = text.lines().map(|line| format!("{}\n", line.strip_prefix("# ").unwrap_or(line))).collect();
    let examples = text.lines().filter(|line| line.starts_with('[') || line.contains(" = "));
    let (config, problems) = read(&examples.collect::<Vec<_>>().join("\n"));
    assert_eq!(problems, [""; 0]);
    assert_eq!(config.theme_options.len(), 2);
}

#[test]
fn the_bundle_gets_all_of_it_back() {
    for config in [Config::default(), another_config()] {
        let (read_back, problems) = read(&config.to_toml());
        assert_eq!(problems, [""; 0], "{}", config.to_toml());
        assert_eq!(read_back, config);
    }
}

#[test]
fn a_wrong_value_costs_only_itself() {
    let (config, problems) = read(concat!(
        "[splash]\ntheme = 3\ndetails = true\n",
        "[display]\nscale = 9\ngpu_wait = -1\n",
        "[unlock]\nfeedback = \"stars\"\n",
        "[plain]\nbackground = \"black\"\ntext = \"#fff\"\n",
    ));
    assert_eq!(
        problems,
        [
            "mlem.toml:2:9 splash.theme: expected a string, not a number",
            "mlem.toml:5:9 display.scale: expected \"auto\" or a number from 0.5 to 8",
            "mlem.toml:6:12 display.gpu_wait: expected a whole number from 0 to 4294967295, not -1",
            "mlem.toml:8:12 unlock.feedback: expected \"dots\" or \"none\", not \"stars\"",
            "mlem.toml:10:14 plain.background: expected a colour such as \"#e2e2ea\", not \"black\"",
            "mlem.toml:11:8 plain.text: expected a colour such as \"#e2e2ea\", not \"#fff\"",
        ]
    );
    assert!(config.splash.details);
    assert_eq!(Config { splash: Splash::default(), ..config }, Config::default());
}

#[test]
fn unknown_settings_are_pointed_out() {
    let (config, problems) = read("[splash]\nthemes = \"x\"\n[dsplay]\n[unlock]\nfeedbak = \"none\"\n");
    assert_eq!(
        problems,
        [
            "mlem.toml:2:1 there is no setting called splash.themes, did you mean theme?",
            "mlem.toml:3:2 there is no setting called dsplay, did you mean display?",
            "mlem.toml:5:1 there is no setting called unlock.feedbak, did you mean feedback?",
        ]
    );
    assert_eq!(config, Config::default());
    let problems = Config::default().apply(Path::new("/etc/mlem/mlem.toml"), "[dsplay]\n");
    assert_eq!(problems[0].severity, Severity::Warning);
    assert_eq!(
        problems[0].in_full(),
        "/etc/mlem/mlem.toml:1:2: warning: there is no setting called dsplay, did you mean display?"
    );
}

#[test]
fn broken_toml_changes_nothing() {
    let (config, problems) = read("[splash]\ndetails = true\ntheme = \n");
    assert_eq!(config, Config::default());
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("mlem.toml:3:"), "{problems:?}");
}

#[test]
fn another_version_is_an_error() {
    let (_, problems) = read("version = 2\n");
    assert_eq!(problems, ["mlem.toml:1:11 version: this Mlem reads version 1, not 2"]);
}

#[test]
fn later_files_win_key_by_key() {
    let mut config = Config::default();
    assert_eq!(config.apply(Path::new("mlem.toml"), "[splash]\ntheme = \"a\"\ndetails = true\n"), []);
    assert_eq!(config.apply(Path::new("mlem.d/10-theme.toml"), "[splash]\ntheme = \"b\"\n"), []);
    assert_eq!((config.splash.theme.as_str(), config.splash.details), ("b", true));
}

#[test]
fn fragments_and_theme_names() {
    assert!(is_fragment("10-theme.toml"));
    assert!(!is_fragment(".10-theme.toml.swp") && !is_fragment("10-theme.toml~") && !is_fragment(".hidden.toml"));
    assert!(is_theme_name("default") && is_theme_name("penumbra-2"));
    assert!(!is_theme_name("") && !is_theme_name("../etc") && !is_theme_name("a/b") && !is_theme_name(".hidden"));
}

proptest! {
    #[test]
    fn nothing_makes_it_panic(text in "[\\[\\]a-z_\\.= \"'#\\n0-9é]{0,80}") {
        let (config, _) = read(&text);
        // And what it read goes into the bundle and back.
        let (again, problems) = read(&config.to_toml());
        prop_assert_eq!(problems, [""; 0]);
        prop_assert_eq!(again, config);
    }
}
