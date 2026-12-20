use std::collections::BTreeSet;
use std::time::Duration;

use proptest::prelude::*;

use super::*;
use crate::progress::Estimate;

fn at(ms: u64) -> Time {
    Time(Duration::from_millis(ms))
}

fn request(file: &str, id: &str) -> Request {
    Request {
        file: file.to_owned(),
        socket: format!("sck.{file}"),
        message: "Please enter passphrase for disk root:".to_owned(),
        id: id.to_owned(),
        kind: Kind::Passphrase,
        target: Some("root".to_owned()),
        echo: false,
        not_after: None,
        accept_cached: false,
        pid: Some(1),
    }
}

/// A splash that holds the display, with one output, and a prompt drawn on it.
fn prompted() -> Splash {
    let mut splash = Splash::new();
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    splash.on(Event::Started, at(0));
    splash.on(Event::Asked(request("ask.1", "cryptsetup:/dev/vda")), at(0));
    splash.on(Event::Flipped(OutputId(1)), at(0));
    splash
}

fn draws(actions: &[Action]) -> Vec<&View> {
    actions.iter().filter_map(|action| if let Action::Draw { view, .. } = action { Some(view) } else { None }).collect()
}

#[test]
fn holds_the_display_once_there_is_a_screen() {
    let mut splash = Splash::new();
    assert_eq!(splash.on(Event::Started, at(0)), [Action::Ready]);
    assert_eq!(splash.on(Event::OutputAdded(OutputId(1)), at(5)), [Action::Hold]);
    assert_eq!(splash.on(Event::OutputAdded(OutputId(2)), at(6)), []);
    assert_eq!(splash.on(Event::Started, at(7)), [], "started once");

    let mut splash = Splash::new();
    assert_eq!(splash.on(Event::OutputAdded(OutputId(1)), at(0)), []);
    assert_eq!(splash.on(Event::Started, at(0)), [Action::Hold, Action::Ready]);
}

#[test]
fn draws_nothing_until_there_is_a_prompt() {
    let mut splash = Splash::new();
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    let actions = splash.on(Event::Started, at(0));
    assert!(draws(&actions).is_empty(), "{actions:?}");
    let actions = splash.on(Event::Asked(request("ask.1", "cryptsetup:/dev/vda")), at(10));
    let views = draws(&actions);
    assert_eq!(views.len(), 1);
    let prompt = views[0].prompt.as_ref().unwrap();
    assert_eq!((prompt.target.as_deref(), prompt.length, prompt.failed), (Some("root"), 0, 0));
}

#[test]
fn an_output_that_shows_nothing_gets_the_bridge_frame() {
    // simpledrm's output is lit: nothing is drawn. The real driver's is
    // dark: the bridge frame, an empty view, at once, and once.
    let mut splash = Splash::new();
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    splash.on(Event::Started, at(0));
    splash.on(Event::OutputRemoved(OutputId(1)), at(5));
    assert!(draws(&splash.on(Event::OutputAdded(OutputId(2)), at(6))).is_empty());
    let actions = splash.on(Event::OutputDark(OutputId(2)), at(6));
    assert_eq!(draws(&actions), [&View::default()]);
    assert!(draws(&splash.on(Event::Flipped(OutputId(2)), at(7))).is_empty());
    // A prompt over it, and the bridge frame again when it has gone.
    let actions = splash.on(Event::Asked(request("ask.1", "cryptsetup:/dev/vda")), at(8));
    assert!(draws(&actions)[0].prompt.is_some());
    splash.on(Event::Flipped(OutputId(2)), at(9));
    let actions = splash.on(Event::Withdrawn { file: "ask.1".to_owned() }, at(10));
    assert_eq!(draws(&actions), [&View::default()]);
    // Before Mlem holds the display, it waits.
    let mut splash = Splash::new();
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    assert!(splash.on(Event::OutputDark(OutputId(1)), at(0)).is_empty());
    assert_eq!(draws(&splash.on(Event::Started, at(0))), [&View::default()]);
}

#[test]
fn waits_for_the_flip_before_drawing_again() {
    let mut splash = prompted();
    assert_eq!(draws(&splash.on(Event::Edit(Edit::Insert), at(1))).len(), 1);
    assert_eq!(splash.on(Event::Edit(Edit::Insert), at(2)), [Action::Secret(SecretEdit::Insert)]);
    let actions = splash.on(Event::Flipped(OutputId(1)), at(3));
    assert_eq!(draws(&actions)[0].prompt.as_ref().unwrap().length, 2);
}

#[test]
fn answers_and_wipes() {
    let mut splash = prompted();
    assert_eq!(splash.on(Event::Edit(Edit::Submit), at(1)), [], "an empty passphrase is not sent");
    splash.on(Event::Edit(Edit::Insert), at(1));
    splash.on(Event::Edit(Edit::Insert), at(1));
    splash.on(Event::Edit(Edit::Erase), at(1));
    let actions = splash.on(Event::Edit(Edit::Submit), at(2));
    assert_eq!(actions[..2], [Action::Answer { socket: "sck.ask.1".into() }, Action::Secret(SecretEdit::Wipe)]);
    assert_eq!(splash.typed(), 0);
    assert!(splash.view().prompt.unwrap().checking);
    assert_eq!(splash.on(Event::Edit(Edit::Insert), at(3)), [], "an answered prompt takes no more keys");
}

#[test]
fn shows_a_wrong_answer_without_blinking() {
    let mut splash = prompted();
    splash.on(Event::Edit(Edit::Insert), at(1));
    splash.on(Event::Edit(Edit::Submit), at(1));
    splash.on(Event::Withdrawn { file: "ask.1".into() }, at(100));
    let checking = splash.view().prompt.unwrap();
    assert!(checking.checking);
    // Until systemd-cryptsetup ends or asks again, however long it takes.
    assert_eq!(splash.next_deadline(), Some(at(100) + CHECKING_AT_MOST));

    splash.on(Event::Asked(request("ask.2", "cryptsetup:/dev/vda")), at(4000));
    let retry = splash.view().prompt.unwrap();
    assert_eq!((retry.failed, retry.checking, retry.length), (1, false, 0));
}

#[test]
fn lets_the_checking_prompt_go_when_the_asker_ends() {
    let mut splash = prompted();
    splash.on(Event::Edit(Edit::Insert), at(1));
    splash.on(Event::Edit(Edit::Submit), at(1));
    splash.on(Event::Withdrawn { file: "ask.1".into() }, at(100));
    splash.on(Event::Flipped(OutputId(1)), at(101));
    splash.on(Event::Flipped(OutputId(1)), at(117));
    assert_eq!(splash.on(Event::Exited { pid: 2 }, at(300)), [], "somebody else");
    let actions = splash.on(Event::Exited { pid: 1 }, at(400));
    assert_eq!(draws(&actions), [&View::default()]);
    assert_eq!(splash.next_deadline(), None);
}

#[test]
fn lets_the_checking_prompt_go_after_a_while() {
    let mut splash = Splash::new();
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    splash.on(Event::Started, at(0));
    let mut nameless = request("ask.1", "cryptsetup:/dev/vda");
    nameless.pid = None;
    splash.on(Event::Asked(nameless), at(1));
    splash.on(Event::Edit(Edit::Insert), at(2));
    splash.on(Event::Edit(Edit::Submit), at(3));
    splash.on(Event::Withdrawn { file: "ask.1".into() }, at(100));
    assert_eq!(splash.next_deadline(), Some(at(100) + CHECKING));
    splash.on(Event::Flipped(OutputId(1)), at(101));
    splash.on(Event::Flipped(OutputId(1)), at(117));
    let actions = splash.on(Event::Tick, at(100) + CHECKING);
    assert_eq!(draws(&actions), [&View::default()]);
    assert_eq!(splash.next_deadline(), None);
}

#[test]
fn wipes_when_another_agent_answers() {
    let mut splash = prompted();
    splash.on(Event::Edit(Edit::Insert), at(1));
    let actions = splash.on(Event::Withdrawn { file: "ask.1".into() }, at(2));
    assert_eq!(actions[0], Action::Secret(SecretEdit::Wipe));
    assert_eq!(splash.typed(), 0);
    assert_eq!(splash.view().prompt, None, "not ours to check");
}

#[test]
fn wipes_when_the_question_expires() {
    let mut splash = prompted();
    let mut expiring = request("ask.2", "cryptsetup:/dev/vdb");
    expiring.not_after = Some(at(5000));
    splash.on(Event::Withdrawn { file: "ask.1".into() }, at(1));
    splash.on(Event::Asked(expiring), at(1));
    splash.on(Event::Edit(Edit::Insert), at(2));
    assert_eq!(splash.next_deadline(), Some(at(5000)));
    let actions = splash.on(Event::Tick, at(5000));
    assert_eq!(actions[0], Action::Secret(SecretEdit::Wipe));
    assert_eq!(splash.view().prompt, None);
}

#[test]
fn answers_the_oldest_request_first() {
    let mut splash = prompted();
    splash.on(Event::Asked(request("ask.2", "cryptsetup:/dev/vdb")), at(1));
    assert_eq!(splash.view().prompt.unwrap().waiting, 1);
    splash.on(Event::Edit(Edit::Insert), at(2));
    let actions = splash.on(Event::Edit(Edit::Submit), at(3));
    assert_eq!(actions[0], Action::Answer { socket: "sck.ask.1".into() });
    splash.on(Event::Withdrawn { file: "ask.1".into() }, at(4));
    let prompt = splash.view().prompt.unwrap();
    assert_eq!((prompt.waiting, prompt.checking), (0, false), "the next one is shown at once");
}

#[test]
fn gives_the_console_back_when_no_screen_is_left() {
    let mut splash = prompted();
    splash.on(Event::Edit(Edit::Insert), at(1));
    assert_eq!(splash.on(Event::OutputRemoved(OutputId(1)), at(10)), []);
    assert_eq!(splash.next_deadline(), Some(at(10) + NO_SCREEN));
    assert_eq!(splash.on(Event::Tick, at(500)), []);
    let actions = splash.on(Event::Tick, at(10) + NO_SCREEN);
    assert_eq!(actions, [Action::Secret(SecretEdit::Wipe), Action::LetGo { console: true }]);
    assert_eq!(splash.on(Event::Edit(Edit::Insert), at(1100)), []);
    assert_eq!(splash.on(Event::OutputAdded(OutputId(2)), at(1200))[0], Action::Hold);
}

#[test]
fn a_new_screen_in_time_keeps_the_display() {
    let mut splash = prompted();
    splash.on(Event::OutputRemoved(OutputId(1)), at(10));
    let actions = splash.on(Event::OutputAdded(OutputId(2)), at(900));
    assert_eq!(draws(&actions).len(), 1);
    assert_eq!(splash.on(Event::Tick, at(10) + NO_SCREEN), []);
}

#[test]
fn leaves_on_sigterm() {
    let mut splash = prompted();
    splash.on(Event::Edit(Edit::Insert), at(1));
    let actions = splash.on(Event::Terminate, at(2));
    assert_eq!(actions, [Action::Secret(SecretEdit::Wipe), Action::LetGo { console: true }, Action::Exit]);
    assert_eq!(splash.on(Event::Asked(request("ask.2", "x")), at(3)), []);
    assert_eq!(splash.next_deadline(), None);
}

#[test]
fn lets_the_vt_switch_and_redraws_after() {
    let mut splash = prompted();
    splash.on(Event::Edit(Edit::Insert), at(1));
    splash.on(Event::Flipped(OutputId(1)), at(1));
    assert_eq!(splash.on(Event::SwitchVt(2), at(2)), [], "not in the initramfs");
    splash.on(Event::RealRoot, at(3));
    assert_eq!(splash.on(Event::SwitchVt(2), at(4)), [Action::SwitchVt(2)]);
    assert_eq!(splash.on(Event::VtRelease, at(5)), [Action::AllowSwitch]);
    assert_eq!(splash.on(Event::Edit(Edit::Insert), at(6)), [], "keys belong to the other VT");
    let actions = splash.on(Event::VtAcquire, at(7));
    assert_eq!(actions[0], Action::TakeBack);
    assert_eq!(draws(&actions)[0].prompt.as_ref().unwrap().length, 1);
}

#[test]
fn shows_caps_lock_and_the_layout() {
    let mut splash = prompted();
    let actions = splash.on(Event::Locks(Locks { caps_lock: true, layout: Some("fr".into()) }), at(1));
    let prompt = draws(&actions)[0].prompt.clone().unwrap();
    assert_eq!((prompt.caps_lock, prompt.layout.as_deref()), (true, Some("fr")));
}

#[test]
fn caps_the_length() {
    let mut splash = prompted();
    for _ in 0..MAX_CHARS {
        splash.on(Event::Edit(Edit::Insert), at(1));
    }
    assert_eq!(splash.on(Event::Edit(Edit::Insert), at(1)), []);
    assert_eq!(splash.typed(), MAX_CHARS);
}

// The properties, over any order of events.

fn shows(actions: &[Action]) -> Vec<(OutputId, bool)> {
    actions
        .iter()
        .filter_map(|action| if let Action::Show { output, whole } = action { Some((*output, *whole)) } else { None })
        .collect()
}

/// A splash with a theme that holds the display, with one output.
fn themed() -> Splash {
    let mut splash = Splash::with_theme();
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    let actions = splash.on(Event::Started, at(0));
    assert_eq!(
        actions,
        [Action::Hold, Action::Ready, Action::StartRenderer { entry: true }, Action::Tell(View::default())]
    );
    splash
}

#[test]
fn the_theme_comes_in_over_the_bridge_frame() {
    let mut splash = themed();
    let actions = splash.on(Event::Asked(request("ask.1", "cryptsetup:/dev/vda")), at(40));
    assert!(matches!(actions.as_slice(), [Action::Tell(view)] if view.prompt.is_some()), "{actions:?}");
    assert_eq!(splash.on(Event::RendererReady, at(80)), []);
    let actions = splash.on(Event::RendererDrew { output: OutputId(1), entering: true }, at(90));
    assert_eq!(shows(&actions), [(OutputId(1), true)], "the first frame is copied whole");
    assert_eq!(
        splash.on(Event::RendererDrew { output: OutputId(1), entering: true }, at(95)),
        [],
        "one frame at a time"
    );
    assert_eq!(
        splash.on(Event::Flipped(OutputId(1)), at(100)),
        [Action::Shown { output: OutputId(1) }, Action::Show { output: OutputId(1), whole: false }]
    );
    assert_eq!(splash.on(Event::Flipped(OutputId(1)), at(116)), [Action::Shown { output: OutputId(1) }]);
}

#[test]
fn the_plain_look_shows_a_prompt_if_the_theme_is_late() {
    let mut splash = themed();
    splash.on(Event::Asked(request("ask.1", "cryptsetup:/dev/vda")), at(40));
    assert_eq!(splash.next_deadline(), Some(at(0) + RENDERER_WAIT));
    let actions = splash.on(Event::Tick, at(0) + RENDERER_WAIT);
    assert_eq!(draws(&actions).len(), 1, "{actions:?}");
    splash.on(Event::Flipped(OutputId(1)), at(310));
    splash.on(Event::RendererReady, at(400));
    // The entry would start from the bridge frame, which is no longer on
    // screen: the plain look stays until the theme's own frames.
    let actions = splash.on(Event::RendererDrew { output: OutputId(1), entering: true }, at(410));
    assert_eq!(actions, [Action::Shown { output: OutputId(1) }]);
    let actions = splash.on(Event::Edit(Edit::Insert), at(415));
    assert_eq!(draws(&actions).len(), 1, "the plain look still draws: {actions:?}");
    splash.on(Event::Flipped(OutputId(1)), at(420));
    let actions = splash.on(Event::RendererDrew { output: OutputId(1), entering: false }, at(800));
    assert_eq!(shows(&actions), [(OutputId(1), true)]);
    splash.on(Event::Flipped(OutputId(1)), at(816));
    let actions = splash.on(Event::Edit(Edit::Insert), at(900));
    assert!(draws(&actions).is_empty(), "the theme has taken over: {actions:?}");
    assert!(
        actions.iter().any(|action| matches!(action, Action::Tell(view) if view.prompt.as_ref().unwrap().length == 2))
    );
}

#[test]
fn a_renderer_that_ends_is_started_again_once() {
    let mut splash = themed();
    splash.on(Event::Asked(request("ask.1", "cryptsetup:/dev/vda")), at(40));
    splash.on(Event::RendererReady, at(80));
    splash.on(Event::RendererDrew { output: OutputId(1), entering: false }, at(90));
    splash.on(Event::Flipped(OutputId(1)), at(100));

    let actions = splash.on(Event::RendererGone, at(1000));
    assert_eq!(actions[0], Action::StartRenderer { entry: false });
    assert!(matches!(&actions[1], Action::Tell(view) if view.prompt.is_some()), "the new one is told at once");
    // Its frame stays on screen meanwhile, and the plain look takes over
    // if the new one is late.
    assert!(draws(&actions).is_empty());
    let actions = splash.on(Event::Tick, at(1000) + RENDERER_WAIT);
    assert_eq!(draws(&actions).len(), 1, "{actions:?}");
    splash.on(Event::Flipped(OutputId(1)), at(1310));
    splash.on(Event::RendererReady, at(1400));
    let actions = splash.on(Event::RendererDrew { output: OutputId(1), entering: false }, at(1410));
    assert_eq!(shows(&actions), [(OutputId(1), true)]);
    splash.on(Event::Flipped(OutputId(1)), at(1420));

    // The second time, the plain look stays.
    let actions = splash.on(Event::RendererGone, at(2000));
    assert!(!actions.iter().any(|action| matches!(action, Action::StartRenderer { .. })));
    assert_eq!(draws(&actions).len(), 1, "{actions:?}");
    assert_eq!(splash.next_deadline(), None);
}

#[test]
fn the_theme_is_shown_whole_after_somebody_else_drew() {
    let mut splash = themed();
    splash.on(Event::RendererReady, at(80));
    splash.on(Event::RendererDrew { output: OutputId(1), entering: false }, at(90));
    // The VT goes while the frame is on its way, and the flip is lost.
    assert!(splash.on(Event::VtRelease, at(95)).contains(&Action::AllowSwitch));
    let actions = splash.on(Event::VtAcquire, at(2000));
    assert_eq!(shows(&actions), [(OutputId(1), true)], "{actions:?}");
    assert_eq!(splash.on(Event::Flipped(OutputId(1)), at(2016)), [Action::Shown { output: OutputId(1) }]);
    // Again, with nothing on its way: the renderer's memory is copied, and
    // it is not answered, since it drew nothing new.
    splash.on(Event::VtRelease, at(3000));
    let actions = splash.on(Event::VtAcquire, at(4000));
    assert_eq!(shows(&actions), [(OutputId(1), true)]);
    assert_eq!(splash.on(Event::Flipped(OutputId(1)), at(4016)), []);
}

#[test]
fn leaving_stops_the_renderer() {
    let mut splash = themed();
    let actions = splash.on(Event::Terminate, at(10));
    assert_eq!(actions[0], Action::StopRenderer);
    assert!(splash.on(Event::RendererGone, at(20)).is_empty());
}

#[test]
fn without_a_theme_there_is_no_renderer() {
    let mut splash = Splash::new();
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    assert_eq!(splash.on(Event::Started, at(0)), [Action::Hold, Action::Ready]);
}

fn plymouth(request: plymouth::Request) -> Event {
    Event::Plymouth { connection: 9, request }
}

fn tells(actions: &[Action]) -> Vec<&View> {
    actions.iter().filter_map(|action| if let Action::Tell(view) = action { Some(view) } else { None }).collect()
}

#[test]
fn esc_clears_the_field_first_and_then_shows_the_log() {
    let mut splash = prompted();
    splash.on(Event::Logged(vec!["[    0.100000] Linux version".into()]), at(1));
    assert!(splash.view().log.is_empty(), "the log goes to the theme only while it is shown");
    splash.on(Event::Edit(Edit::Insert), at(2));
    assert_eq!(splash.on(Event::Edit(Edit::Escape), at(3))[0], Action::Secret(SecretEdit::Wipe));
    assert!(!splash.view().details);
    splash.on(Event::Edit(Edit::Escape), at(4));
    let view = splash.view();
    assert!(view.details);
    assert_eq!(view.log, ["[    0.100000] Linux version"]);
    assert!(view.prompt.is_some(), "the prompt stays");
    splash.on(Event::Plymouth { connection: 1, request: plymouth::Request::Update("sysroot.mount".into()) }, at(5));
    assert_eq!(splash.view().log.last().map(String::as_str), Some("[  OK  ] sysroot.mount"));
    assert_eq!(splash.view().status, "sysroot.mount");
    splash.on(Event::Edit(Edit::Escape), at(6));
    assert!(!splash.view().details);
    // The plain look draws none of it.
    assert_eq!(splash.view().plain(), View { prompt: splash.view().prompt, ..View::default() });
}

#[test]
fn the_log_keeps_its_last_lines() {
    let mut splash = Splash::new().showing_details();
    splash.on(Event::Logged((0..LOG_LINES + 5).map(|n| format!("line {n}")).collect()), at(0));
    let log = splash.view().log;
    assert_eq!(log.len(), LOG_LINES);
    assert_eq!(log[0], "line 5");
}

#[test]
fn the_phase_follows_change_mode_and_an_update_stays_to_the_end() {
    let mut splash = Splash::new();
    assert_eq!(splash.view().phase, Phase::Boot);
    splash.on(plymouth(plymouth::Request::ChangeMode(plymouth::Mode::Shutdown)), at(0));
    assert_eq!(splash.view().phase, Phase::Shutdown);
    splash.on(plymouth(plymouth::Request::ChangeMode(plymouth::Mode::SystemUpgrade)), at(0));
    splash.on(plymouth(plymouth::Request::SystemUpdate(42)), at(0));
    assert_eq!((splash.view().phase, splash.view().update_progress), (Phase::Update, 0.42));
    splash.on(plymouth(plymouth::Request::ChangeMode(plymouth::Mode::Reboot)), at(0));
    assert_eq!(splash.view().phase, Phase::Update, "the machine restarts behind the update");
    splash.on(plymouth(plymouth::Request::ChangeMode(plymouth::Mode::FirmwareUpgrade)), at(0));
    assert_eq!(splash.view().phase, Phase::FirmwareUpdate);
}

#[test]
fn a_token_that_waits_to_be_touched_is_a_prompt() {
    let mut splash = Splash::new();
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    splash.on(Event::Started, at(0));
    splash.on(plymouth(plymouth::Request::ShowMessage("Checking disks".into())), at(1));
    splash.on(Event::Flipped(OutputId(1)), at(1));
    // As systemd-cryptsetup sends it: the message, and progress paused.
    let actions = splash.on(plymouth(plymouth::Request::ShowMessage(TOUCH_MESSAGES[0].into())), at(2));
    splash.on(plymouth(plymouth::Request::PauseProgress), at(2));
    let view = &draws(&actions)[0];
    let prompt = view.prompt.as_ref().unwrap();
    assert_eq!((prompt.kind, prompt.message.as_str()), (Kind::Touch, TOUCH_MESSAGES[0]));
    assert_eq!(view.messages, ["Checking disks"], "it is not a message as well");
    assert_eq!(splash.on(Event::Edit(Edit::Insert), at(3)), [], "nothing is typed for it");
    // Touched: systemd hides it with an empty message.
    splash.on(Event::Flipped(OutputId(1)), at(4));
    let actions = splash.on(plymouth(plymouth::Request::ShowMessage(String::new())), at(5));
    assert_eq!(draws(&actions)[0].prompt, None);
    assert_eq!(splash.view().messages, ["Checking disks"]);
    // A passphrase's prompt comes first; the touch stays a message meanwhile.
    splash.on(plymouth(plymouth::Request::ShowMessage(TOUCH_MESSAGES[1].into())), at(6));
    splash.on(Event::Asked(request("ask.1", "cryptsetup:/dev/vda")), at(6));
    let view = splash.view();
    assert_eq!(view.prompt.unwrap().kind, Kind::Passphrase);
    assert_eq!(view.messages, ["Checking disks", TOUCH_MESSAGES[1]]);
}

#[test]
fn the_end_of_the_boot_is_saved_once_without_the_waiting() {
    let mut splash = Splash::new().with_progress("default", None);
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    splash.on(Event::Started, at(0));
    splash.on(plymouth(plymouth::Request::Update("systemd-udevd.service".into())), at(500));
    // Four seconds at a prompt count for nothing.
    splash.on(Event::Asked(request("ask.1", "cryptsetup:/dev/vda")), at(1000));
    splash.on(plymouth(plymouth::Request::Update("systemd-udevd.service".into())), at(2000));
    splash.on(Event::Edit(Edit::Insert), at(4900));
    splash.on(Event::Edit(Edit::Submit), at(5000));
    splash.on(plymouth(plymouth::Request::Update("sysroot.mount".into())), at(6000));
    let actions = splash.on(plymouth(plymouth::Request::Deactivate), at(8000));
    let saved: Vec<&Boot> =
        actions.iter().filter_map(|action| if let Action::Save(boot) = action { Some(boot) } else { None }).collect();
    assert_eq!(
        saved,
        [&Boot {
            theme: "default".into(),
            waiting_ms: 4000,
            end_ms: 4000,
            units: vec![("systemd-udevd.service".into(), 500), ("sysroot.mount".into(), 2000)],
        }]
    );
    let at_reply = actions.iter().position(|action| matches!(action, Action::Reply { .. })).unwrap();
    assert!(matches!(actions[at_reply + 1], Action::Save(_)), "after the answer: the display manager goes on");
    splash.on(plymouth(plymouth::Request::Reactivate), at(9000));
    let actions = splash.on(plymouth(plymouth::Request::Quit { retain: false }), at(9500));
    assert!(!actions.iter().any(|action| matches!(action, Action::Save(_))), "{actions:?}");
    assert_eq!(actions.last(), Some(&Action::Exit));
}

#[test]
fn quit_saves_too_but_not_at_shutdown_nor_after_an_update() {
    let mut splash = Splash::new();
    let actions = splash.on(plymouth(plymouth::Request::Quit { retain: false }), at(3000));
    assert!(matches!(actions[actions.len() - 2], Action::Save(Boot { end_ms: 3000, .. })), "{actions:?}");
    let mut splash = Splash::new().in_phase(Phase::Reboot);
    let actions = splash.on(plymouth(plymouth::Request::Quit { retain: false }), at(3000));
    assert!(!actions.iter().any(|action| matches!(action, Action::Save(_))), "{actions:?}");
    let mut splash = Splash::new();
    splash.on(plymouth(plymouth::Request::ChangeMode(plymouth::Mode::Updates)), at(1000));
    let actions = splash.on(plymouth(plymouth::Request::Quit { retain: false }), at(3000));
    assert!(!actions.iter().any(|action| matches!(action, Action::Save(_))), "{actions:?}");
}

#[test]
fn progress_moves_on_by_itself_and_stands_while_a_prompt_waits() {
    let boots = [Boot { theme: "default".into(), waiting_ms: 0, end_ms: 4000, units: Vec::new() }];
    let mut splash = themed_with(Splash::with_theme().with_progress("default", Estimate::new(&boots, "default")));
    let deadline = splash.next_deadline().unwrap();
    assert_eq!(deadline, at(0) + PROGRESS_EVERY);
    let actions = splash.on(Event::Tick, at(1000));
    assert_eq!(tells(&actions)[0].progress, Some(0.25));
    splash.on(Event::Asked(request("ask.1", "cryptsetup:/dev/vda")), at(1000));
    assert!(splash.next_deadline().is_none(), "no ticks while it waits");
    splash.on(Event::Withdrawn { file: "ask.1".into() }, at(3000));
    let actions = splash.on(Event::Tick, at(4000));
    assert_eq!(tells(&actions)[0].progress, Some(0.5), "the two seconds at the prompt are left out");
    // Without earlier boots of this theme, it is not known.
    let mut splash = themed_with(Splash::with_theme().with_progress("rise", Estimate::new(&boots, "rise")));
    assert_eq!(splash.view().progress, None);
    assert!(splash.next_deadline().is_some_and(|deadline| deadline > at(0) + PROGRESS_EVERY), "only the renderer's");
    assert!(tells(&splash.on(Event::Tick, at(1000))).is_empty());
}

#[test]
fn at_shutdown_the_outputs_get_the_bridge_frame_at_once() {
    let mut splash = Splash::with_theme().in_phase(Phase::Reboot);
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    let actions = splash.on(Event::Started, at(0));
    assert!(actions.contains(&Action::StartRenderer { entry: true }));
    // The renderer is late: the bridge frame hides the console meanwhile.
    let actions = splash.on(Event::Tick, at(300));
    assert_eq!(draws(&actions), [&View::default()]);
    assert_eq!(splash.view().phase, Phase::Reboot);
}

#[test]
fn at_shutdown_systemd_hears_of_mlem_once_the_theme_is_in() {
    // The theme's own frame after its entry: then, and not before.
    let mut splash = Splash::with_theme().in_phase(Phase::Shutdown);
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    let actions = splash.on(Event::Started, at(0));
    assert!(!actions.contains(&Action::Ready), "{actions:?}");
    splash.on(Event::RendererReady, at(30));
    let actions = splash.on(Event::RendererDrew { output: OutputId(1), entering: true }, at(40));
    assert!(!actions.contains(&Action::Ready), "an entry's frame is not the theme yet: {actions:?}");
    splash.on(Event::Flipped(OutputId(1)), at(50));
    let actions = splash.on(Event::RendererDrew { output: OutputId(1), entering: false }, at(440));
    assert_eq!(actions.iter().filter(|action| **action == Action::Ready).count(), 1, "{actions:?}");
    assert!(!splash.on(Event::Tick, at(1000)).contains(&Action::Ready), "once");
    // A theme that never comes holds the machine up for a second at most.
    let mut splash = Splash::with_theme().in_phase(Phase::Reboot);
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    splash.on(Event::Started, at(0));
    assert!(!splash.on(Event::Tick, at(999)).contains(&Action::Ready));
    assert_eq!(splash.next_deadline(), Some(at(1000)));
    assert!(splash.on(Event::Tick, at(1000)).contains(&Action::Ready));
    // The plain look is there at once, and so is Mlem.
    let mut splash = Splash::new().in_phase(Phase::Reboot);
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    assert!(splash.on(Event::Started, at(0)).contains(&Action::Ready));
}

/// A splash with a theme that holds the display, with one output.
fn themed_with(mut splash: Splash) -> Splash {
    splash.on(Event::OutputAdded(OutputId(1)), at(0));
    splash.on(Event::Started, at(0));
    splash
}

fn any_event() -> impl Strategy<Value = Event> {
    let output = (0u32..3).prop_map(OutputId);
    let file = (0u8..3).prop_map(|n| format!("ask.{n}"));
    let pid = proptest::option::of(1u32..3);
    let asked = (file.clone(), 0u8..2, any::<bool>(), proptest::option::of(0u64..20_000), pid).prop_map(
        |(file, id, echo, not_after, pid)| {
            let mut request = request(&file, &format!("cryptsetup:/dev/vd{id}"));
            request.echo = echo;
            request.not_after = not_after.map(at);
            request.pid = pid;
            Event::Asked(request)
        },
    );
    let connection = 0u32..3;
    let plymouth = prop_oneof![
        Just(plymouth::Request::Ping),
        Just(plymouth::Request::Update("sysroot.mount".into())),
        Just(plymouth::Request::HasActiveVt),
        Just(plymouth::Request::Deactivate),
        Just(plymouth::Request::Reactivate),
        Just(plymouth::Request::HideSplash),
        Just(plymouth::Request::ShowSplash),
        Just(plymouth::Request::Password("Disk".into())),
        Just(plymouth::Request::Question("Why?".into())),
        Just(plymouth::Request::CachedPassword),
        Just(plymouth::Request::ShowMessage("Touch the token".into())),
        Just(plymouth::Request::HideMessage("Touch the token".into())),
        Just(plymouth::Request::ShowMessage(TOUCH_MESSAGES[0].into())),
        Just(plymouth::Request::ShowMessage(String::new())),
        Just(plymouth::Request::Reload),
        Just(plymouth::Request::ChangeMode(plymouth::Mode::Updates)),
        Just(plymouth::Request::ChangeMode(plymouth::Mode::Reboot)),
        Just(plymouth::Request::SystemUpdate(40)),
        Just(plymouth::Request::PauseProgress),
        Just(plymouth::Request::UnpauseProgress),
    ];
    let edit = prop_oneof![
        8 => Just(Edit::Insert),
        2 => Just(Edit::Erase),
        1 => Just(Edit::Clear),
        2 => Just(Edit::Submit),
        1 => Just(Edit::Escape),
    ];
    prop_oneof![
        1 => Just(Event::Started),
        2 => output.clone().prop_map(Event::OutputAdded),
        1 => output.clone().prop_map(Event::OutputDark),
        1 => output.clone().prop_map(Event::OutputRemoved),
        3 => output.prop_map(Event::Flipped),
        2 => asked,
        1 => file.prop_map(|file| Event::Withdrawn { file }),
        10 => edit.prop_map(Event::Edit),
        1 => (any::<bool>(), any::<bool>()).prop_map(|(caps_lock, two)| Event::Locks(Locks {
            caps_lock,
            layout: two.then(|| "fr".to_owned()),
        })),
        1 => Just(Event::VtRelease),
        1 => Just(Event::VtAcquire),
        1 => (1u32..7).prop_map(Event::SwitchVt),
        1 => Just(Event::RealRoot),
        1 => (1u32..3).prop_map(|pid| Event::Exited { pid }),
        1 => Just(Event::CtrlAltDelete),
        1 => Just(Event::Tick),
        1 => Just(Event::Logged(vec!["[    1.000000] usb 1-1: new device".to_owned()])),
        4 => (connection.clone(), plymouth).prop_map(|(connection, request)| Event::Plymouth { connection, request }),
        1 => connection.prop_map(|connection| Event::PlymouthClosed { connection }),
    ]
}

/// Events, each with the milliseconds since the one before, and maybe a
/// `SIGTERM` at the end.
fn any_run() -> impl Strategy<Value = Vec<(u64, Event)>> {
    let step = (prop_oneof![3 => 0u64..50, 1 => 0u64..4000], any_event());
    let end = prop_oneof![
        Just(None),
        Just(Some(Event::Terminate)),
        any::<bool>()
            .prop_map(|retain| Some(Event::Plymouth { connection: 9, request: plymouth::Request::Quit { retain } })),
    ];
    (proptest::collection::vec(step, 0..80), end).prop_map(|(mut steps, end)| {
        steps.extend(end.map(|end| (0, end)));
        steps
    })
}

/// What the actions say, kept apart from the splash's own state.
#[derive(Default)]
struct Model {
    held: bool,
    /// Another VT is in front.
    away: bool,
    /// Let go with the buffers kept: `deactivate` or `hide-splash`.
    kept: bool,
    typed: u32,
    flipping: BTreeSet<OutputId>,
    outputs: BTreeSet<OutputId>,
    /// Outputs that showed nothing when they came.
    dark: BTreeSet<OutputId>,
    drawn: std::collections::BTreeMap<OutputId, View>,
    asked: bool,
    taken_back: bool,
    ready: u32,
    exited: bool,
    saved: bool,
}

/// The renderer, as the actions have started and told it.
struct RendererModel {
    since: Time,
    ready: bool,
    told: Option<View>,
    /// Outputs it has drawn a frame for, which it waits to hear is shown.
    waiting: BTreeSet<OutputId>,
}

/// Renderer events, as well as the others: each is used only where it can
/// happen.
fn any_run_with_theme() -> impl Strategy<Value = Vec<(u64, Event)>> {
    let renderer = prop_oneof![
        2 => Just(Event::RendererReady),
        6 => ((1u32..4).prop_map(OutputId), any::<bool>()).prop_map(|(output, entering)| Event::RendererDrew { output, entering }),
        1 => Just(Event::RendererGone),
    ];
    let step = (prop_oneof![3 => 0u64..50, 1 => 0u64..4000], prop_oneof![3 => any_event(), 2 => renderer]);
    (proptest::collection::vec(step, 0..80), any::<bool>()).prop_map(|(mut steps, terminate)| {
        if terminate {
            steps.push((0, Event::Terminate));
        }
        steps
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1000, ..ProptestConfig::default() })]

    #[test]
    fn keeps_its_promises(run in any_run()) {
        keeps_promises(run, false)?;
    }

    #[test]
    fn keeps_its_promises_with_a_theme(run in any_run_with_theme()) {
        keeps_promises(run, true)?;
    }
}

fn keeps_promises(run: Vec<(u64, Event)>, theme: bool) -> Result<(), TestCaseError> {
    // With earlier boots: progress moves, and the renderer is told.
    let boots = [crate::state::Boot {
        theme: "default".into(),
        waiting_ms: 0,
        end_ms: 3000,
        units: vec![("sysroot.mount".into(), 1000)],
    }];
    let estimate = crate::progress::Estimate::new(&boots, "default");
    let mut splash = if theme { Splash::with_theme().with_progress("default", estimate) } else { Splash::new() };
    let mut model = Model::default();
    let mut renderer: Option<RendererModel> = None;
    let mut starts = 0;
    let mut themed: BTreeSet<OutputId> = BTreeSet::new();
    // Outputs that showed the theme when somebody else drew.
    let mut repaint: BTreeSet<OutputId> = BTreeSet::new();
    let mut now = at(0);
    for (wait, event) in run {
        now = now + Duration::from_millis(wait);
        // What the renderer cannot do does not happen.
        match (&event, renderer.as_mut()) {
            (Event::RendererReady, Some(running)) if !running.ready => running.ready = true,
            (Event::RendererDrew { output, .. }, Some(running))
                if running.ready && model.outputs.contains(output) && !running.waiting.contains(output) =>
            {
                running.waiting.insert(*output);
            }
            (Event::RendererGone, Some(_)) => renderer = None,
            (Event::RendererReady | Event::RendererDrew { .. } | Event::RendererGone, _) => continue,
            _ => {}
        }
        match &event {
            Event::OutputAdded(id) => {
                model.outputs.insert(*id);
            }
            Event::OutputDark(id) => {
                if model.outputs.contains(id) {
                    model.dark.insert(*id);
                }
            }
            Event::OutputRemoved(id) => {
                model.outputs.remove(id);
                model.dark.remove(id);
                model.flipping.remove(id);
                model.drawn.remove(id);
                themed.remove(id);
                repaint.remove(id);
                if let Some(running) = renderer.as_mut() {
                    running.waiting.remove(id);
                }
            }
            Event::Flipped(id) => {
                model.flipping.remove(id);
            }
            Event::Asked(_) => model.asked = true,
            Event::Plymouth {
                request:
                    plymouth::Request::Password(_) | plymouth::Request::Question(_) | plymouth::Request::ShowMessage(_),
                ..
            } => {
                model.asked = true;
            }
            _ => {}
        }
        let (could_prompt, gone) = (model.held || model.away, model.exited);
        let actions = splash.on(event.clone(), now);
        prop_assert!(!model.exited || actions.is_empty(), "acted after exiting: {actions:?}");
        let view = splash.view();
        let mut answered = false;
        let mut replies = Vec::new();
        for action in &actions {
            match action {
                Action::Ready => model.ready += 1,
                Action::Hold => {
                    prop_assert!(!model.held && !model.away, "held twice");
                    model.held = true;
                    if model.kept {
                        // Shown again after `reactivate` or `show-splash`: somebody else drew.
                        model.kept = false;
                        model.taken_back = true;
                        model.flipping.clear();
                        repaint.clone_from(&themed);
                    }
                }
                Action::Deactivate { .. } => {
                    prop_assert!(model.held || model.away, "deactivated what it did not hold");
                    prop_assert_eq!(model.typed, 0, "let go of the keyboard before wiping");
                    model.held = false;
                    model.away = false;
                    model.kept = true;
                }
                Action::Close => {
                    prop_assert!(model.kept, "closed what it had not kept");
                    model.kept = false;
                }
                Action::Reply { connection, reply } => {
                    if *reply == Reply::Typed {
                        prop_assert!(model.held);
                        prop_assert!(
                            model.typed > 0
                                || view.prompt.as_ref().is_some_and(|prompt| prompt.echo && prompt.checking),
                            "sent an empty passphrase"
                        );
                        answered = true;
                    }
                    replies.push((*connection, *reply));
                }
                Action::LetGo { .. } => {
                    prop_assert!(model.held || model.away, "let go of what it did not hold");
                    prop_assert_eq!(model.typed, 0, "let go before wiping");
                    model.held = false;
                    model.away = false;
                }
                Action::AllowSwitch => {
                    prop_assert!(model.held);
                    model.held = false;
                    model.away = true;
                }
                Action::TakeBack => {
                    prop_assert!(model.away);
                    model.held = true;
                    model.away = false;
                    model.taken_back = true;
                    model.flipping.clear();
                    repaint.clone_from(&themed);
                }
                Action::Draw { output, view: drawn } => {
                    prop_assert!(model.held, "drew without the display");
                    prop_assert!(model.outputs.contains(output), "drew on an output that is gone");
                    prop_assert!(model.flipping.insert(*output), "drew while a frame was on its way");
                    // A theme's frame that the plain look takes the place of
                    // is new too: its renderer has gone.
                    prop_assert!(
                        model.asked || model.taken_back || model.dark.contains(output) || themed.contains(output),
                        "drew before there was anything new"
                    );
                    prop_assert_eq!(drawn, &view.plain(), "drew an old view");
                    model.drawn.insert(*output, drawn.clone());
                    themed.remove(output);
                    repaint.remove(output);
                }
                Action::StartRenderer { entry } => {
                    prop_assert!(theme && renderer.is_none(), "started a second renderer");
                    // A restart draws only into memory: the display may be somebody else's.
                    prop_assert!(model.held || !*entry, "started the renderer without a screen");
                    starts += 1;
                    prop_assert!(starts <= 2, "started the renderer a third time");
                    prop_assert_eq!(*entry, starts == 1, "the entry is the first renderer's only");
                    renderer = Some(RendererModel { since: now, ready: false, told: None, waiting: BTreeSet::new() });
                }
                Action::StopRenderer => {
                    prop_assert!(renderer.is_some(), "stopped no renderer");
                    renderer = None;
                }
                Action::Tell(told) => {
                    let Some(running) = renderer.as_mut() else { return Err(TestCaseError::fail("told no renderer")) };
                    prop_assert_eq!(told, &view, "told an old view");
                    running.told = Some(told.clone());
                }
                Action::Show { output, whole } => {
                    prop_assert!(model.held, "showed without the display");
                    prop_assert!(model.outputs.contains(output), "showed on an output that is gone");
                    let Some(running) = renderer.as_ref() else {
                        return Err(TestCaseError::fail("showed without a renderer"));
                    };
                    let again = repaint.remove(output);
                    prop_assert!(running.waiting.contains(output) || again, "showed a frame that was never drawn");
                    prop_assert!(*whole || !again, "showed a part after somebody else drew");
                    prop_assert!(model.flipping.insert(*output), "showed while a frame was on its way");
                    prop_assert!(*whole || themed.contains(output), "showed a part over another look");
                    themed.insert(*output);
                    model.drawn.remove(output);
                }
                Action::Shown { output } => {
                    let Some(running) = renderer.as_mut() else {
                        return Err(TestCaseError::fail("answered no renderer"));
                    };
                    prop_assert!(running.waiting.remove(output), "answered a frame that was never drawn");
                }
                Action::Secret(SecretEdit::Insert) => {
                    model.typed += 1;
                    prop_assert!(model.typed <= MAX_CHARS);
                }
                Action::Secret(SecretEdit::Erase) => {
                    prop_assert!(model.typed > 0, "erased nothing");
                    model.typed -= 1;
                }
                Action::Secret(SecretEdit::Wipe) => model.typed = 0,
                Action::Answer { .. } => {
                    prop_assert!(model.held);
                    // The answered prompt is still in front, saying that it is being checked.
                    prop_assert!(
                        model.typed > 0 || view.prompt.as_ref().is_some_and(|prompt| prompt.echo && prompt.checking),
                        "sent an empty passphrase"
                    );
                    answered = true;
                }
                Action::SwitchVt(_) => prop_assert!(model.held),
                Action::CtrlAltDelete => {}
                Action::Save(_) => {
                    prop_assert!(!model.saved, "saved the boot twice");
                    model.saved = true;
                }
                Action::Exit => {
                    prop_assert_eq!(model.typed, 0, "exited before wiping");
                    model.exited = true;
                }
            }
        }
        // Every request of Plymouth's is answered at once, but a prompt
        // that can be shown, which is answered when it is.
        if let Event::Plymouth { connection, request } = &event
            && !gone
        {
            let prompt = matches!(request, plymouth::Request::Password(_) | plymouth::Request::Question(_));
            let own: Vec<Reply> = replies.iter().filter(|(to, _)| to == connection).map(|(_, reply)| *reply).collect();
            // A prompt of the same connection's that can no longer be
            // shown gets NO ANSWER after.
            if prompt && could_prompt {
                prop_assert!(
                    own.is_empty() || own == [Reply::NoAnswer],
                    "answered a prompt before anything was typed: {:?}",
                    own
                );
            } else if prompt {
                prop_assert_eq!(own, [Reply::NoAnswer]);
            } else {
                prop_assert!(
                    !own.is_empty() && own[1..].iter().all(|reply| *reply == Reply::NoAnswer),
                    "{:?} got {:?}",
                    request,
                    own
                );
            }
        }
        prop_assert!(!answered || model.typed == 0, "kept the passphrase after answering");
        prop_assert_eq!(model.typed, splash.typed());
        prop_assert!(model.ready <= 1);
        if model.exited {
            prop_assert!(!model.held && !model.away && !model.kept);
            prop_assert!(renderer.is_none(), "left the renderer running");
            prop_assert_eq!(splash.next_deadline(), None);
            continue;
        }
        if let Some(running) = &renderer {
            prop_assert_eq!(running.told.as_ref(), Some(&view), "the renderer does not know the view");
        }

        // What was typed belongs to the prompt in front, which takes keys.
        // It stays while another VT is in front: the prompt is still open.
        // A token that waits to be touched is no request: the console has nothing to ask.
        let open = view.prompt.as_ref().filter(|prompt| !prompt.checking && prompt.kind != Kind::Touch);
        if !(model.held || model.away) || open.is_none() {
            prop_assert_eq!(model.typed, 0, "kept keys with no prompt to take them");
        }
        if let Some(prompt) = &view.prompt {
            prop_assert_eq!(prompt.length, model.typed);
            prop_assert!(prompt.not_after.is_none_or(|not_after| not_after > now), "showed an expired question");
        }

        // Every screen is up to date, but for frames on their way, and
        // those that the renderer draws: the theme or the bridge frame
        // while the plain look waits for it.
        let plain_waits = renderer.as_ref().is_some_and(|running| running.ready || now < running.since + RENDERER_WAIT);
        if let Some(running) = renderer.as_ref().filter(|running| !running.ready && now < running.since + RENDERER_WAIT)
        {
            prop_assert!(splash.next_deadline().is_some_and(|deadline| deadline <= running.since + RENDERER_WAIT));
        }
        if model.held {
            for output in &model.outputs {
                if model.flipping.contains(output) {
                    continue;
                }
                if themed.contains(output) {
                    prop_assert!(renderer.is_some(), "left a frame of a renderer that has gone");
                    continue;
                }
                if plain_waits && !model.drawn.contains_key(output) {
                    continue;
                }
                match model.drawn.get(output) {
                    Some(drawn) => prop_assert_eq!(drawn, &view.plain(), "left an old frame on screen"),
                    None => {
                        prop_assert!(view.is_empty(), "left a prompt undrawn");
                        prop_assert!(!model.dark.contains(output), "left an output dark");
                    }
                }
            }
        }

        // A prompt nobody can see is given to the console in time.
        if model.held && model.outputs.is_empty() && open.is_some() {
            let deadline = splash.next_deadline();
            prop_assert!(deadline.is_some_and(|deadline| deadline <= now + NO_SCREEN), "no deadline: {deadline:?}");
        }
    }
    Ok(())
}
