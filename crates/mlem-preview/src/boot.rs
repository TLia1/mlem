//! A made-up boot (docs/design/themes.md, "Previewing"): what the theme is
//! told as the boot goes on, and what the keys typed in the window do to
//! the prompt, as `mlemd` would tell it.

use std::time::Duration;

use clap::ValueEnum;
use mlem_core::renderer::{Phase, Prompt, PromptKind, View};

/// The passphrase that is refused. Any other unlocks.
pub const WRONG: &str = "wrong";

/// How long an answer is checked, as systemd-cryptsetup would.
const CHECKING: Duration = Duration::from_millis(1200);
/// How long the boot goes on after a disk is open, before the next one asks.
const AFTER: Duration = Duration::from_secs(4);

/// A moment of the boot to show, or to start from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Moment {
    /// The boot, with nothing to ask.
    Boot,
    /// A passphrase prompt, with three characters typed.
    Prompt,
    /// After a wrong passphrase.
    Wrong,
    /// While the answer is checked.
    Checking,
    /// Two messages of `plymouth display-message`.
    Messages,
    /// An offline update, 42 % done.
    Update,
    Shutdown,
    Reboot,
}

impl Moment {
    /// The one after, for the window's F6.
    pub fn next(self) -> Self {
        let all = Self::value_variants();
        let at = all.iter().position(|moment| *moment == self).unwrap_or(0);
        all[(at + 1) % all.len()]
    }
}

/// What happens next by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The answer has been checked.
    Checked,
    /// The next disk asks.
    Ask,
}

/// The made-up boot.
pub struct Play {
    view: View,
    typed: String,
    /// The disks opened so far.
    opened: u32,
    /// What happens next, and after how long, from when it was set.
    next: Option<(Duration, Step)>,
}

impl Play {
    pub fn new(moment: Moment) -> Self {
        let mut play = Self { view: View::default(), typed: String::new(), opened: 0, next: None };
        play.go_to(moment);
        play
    }

    pub fn view(&self) -> &View {
        &self.view
    }

    /// How long until something happens by itself, from when it was set.
    pub fn waits(&self) -> Option<Duration> {
        self.next.map(|(after, _)| after)
    }

    pub fn go_to(&mut self, moment: Moment) {
        let layout = self.view.prompt.as_ref().map(|prompt| prompt.layout.clone()).unwrap_or_default();
        let caps_lock = self.view.prompt.as_ref().is_some_and(|prompt| prompt.caps_lock);
        self.view = View::default();
        self.typed.clear();
        self.next = None;
        match moment {
            Moment::Boot => {}
            Moment::Prompt | Moment::Wrong | Moment::Checking => {
                self.ask();
                self.typed = "mle".to_owned();
                let prompt = self.view.prompt.as_mut().expect("just asked");
                prompt.length = 3;
                prompt.failed = u32::from(moment == Moment::Wrong);
                prompt.checking = moment == Moment::Checking;
                if moment == Moment::Wrong {
                    prompt.length = 0;
                    self.typed.clear();
                }
            }
            Moment::Messages => {
                self.view.messages =
                    vec!["Touch the security key".to_owned(), "Checking the file system on /dev/vda2".to_owned()];
            }
            Moment::Update => {
                self.view.phase = Phase::Update;
                self.view.update_progress = 0.42;
            }
            Moment::Shutdown => self.view.phase = Phase::Shutdown,
            Moment::Reboot => self.view.phase = Phase::Reboot,
        }
        if let Some(prompt) = &mut self.view.prompt {
            prompt.layout = layout;
            prompt.caps_lock = caps_lock;
        }
    }

    /// Which moment it shows, as far as one does: for F6.
    pub fn moment(&self) -> Moment {
        match (&self.view.prompt, self.view.phase, self.view.messages.is_empty()) {
            (Some(prompt), _, _) if prompt.checking => Moment::Checking,
            (Some(prompt), _, _) if prompt.failed > 0 => Moment::Wrong,
            (Some(_), _, _) => Moment::Prompt,
            (None, Phase::Update, _) => Moment::Update,
            (None, Phase::Shutdown, _) => Moment::Shutdown,
            (None, Phase::Reboot, _) => Moment::Reboot,
            (None, _, false) => Moment::Messages,
            (None, _, true) => Moment::Boot,
        }
    }

    fn ask(&mut self) {
        let target = if self.opened.is_multiple_of(2) { "root" } else { "home" };
        self.view.prompt = Some(Prompt {
            kind: PromptKind::Passphrase,
            message: format!("Please enter passphrase for disk {target}:"),
            target: target.to_owned(),
            length: 0,
            shown: String::new(),
            failed: 0,
            checking: false,
            caps_lock: false,
            layout: String::new(),
            expires_at_ms: None,
            waiting: 0,
        });
    }

    fn open_prompt(&mut self) -> Option<&mut Prompt> {
        self.view.prompt.as_mut().filter(|prompt| !prompt.checking)
    }

    pub fn type_text(&mut self, text: &str) {
        let Some(prompt) = self.open_prompt() else { return };
        prompt.length += text.chars().count() as u32;
        self.typed.push_str(text);
    }

    pub fn erase(&mut self) {
        let Some(prompt) = self.open_prompt() else { return };
        prompt.length = prompt.length.saturating_sub(1);
        self.typed.pop();
    }

    pub fn clear(&mut self) {
        let Some(prompt) = self.open_prompt() else { return };
        prompt.length = 0;
        self.typed.clear();
    }

    pub fn submit(&mut self) {
        let Some(prompt) = self.open_prompt() else { return };
        if prompt.length == 0 {
            return;
        }
        prompt.checking = true;
        self.next = Some((CHECKING, Step::Checked));
    }

    pub fn toggle_caps_lock(&mut self) {
        if let Some(prompt) = &mut self.view.prompt {
            prompt.caps_lock = !prompt.caps_lock;
        }
    }

    /// A second layout, as with two in `vconsole.conf`, or none.
    pub fn toggle_layout(&mut self) {
        if let Some(prompt) = &mut self.view.prompt {
            prompt.layout = if prompt.layout.is_empty() { "fr".to_owned() } else { String::new() };
        }
    }

    /// What [`Self::next`] said.
    pub fn go_on(&mut self) {
        let Some((_, step)) = self.next.take() else { return };
        match step {
            Step::Checked if self.typed == WRONG => {
                let prompt = self.view.prompt.as_mut().expect("it was checked");
                prompt.checking = false;
                prompt.failed += 1;
                prompt.length = 0;
                self.typed.clear();
            }
            Step::Checked => {
                self.view.prompt = None;
                self.typed.clear();
                self.opened += 1;
                self.next = Some((AFTER, Step::Ask));
            }
            Step::Ask => self.ask(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_passphrase_is_refused_and_another_unlocks() {
        let mut play = Play::new(Moment::Boot);
        play.go_to(Moment::Prompt);
        play.clear();
        play.type_text(WRONG);
        play.submit();
        play.type_text("x");
        assert_eq!(play.view().prompt.as_ref().map(|prompt| (prompt.length, prompt.checking)), Some((5, true)));
        play.go_on();
        assert_eq!(play.moment(), Moment::Wrong);
        play.type_text("mlem");
        play.erase();
        play.type_text("m");
        play.submit();
        play.go_on();
        assert_eq!(play.moment(), Moment::Boot);
        play.go_on();
        assert_eq!(play.view().prompt.as_ref().map(|prompt| prompt.target.as_str()), Some("home"));
    }

    #[test]
    fn every_moment_is_itself() {
        for &moment in Moment::value_variants() {
            assert_eq!(Play::new(moment).moment(), moment);
        }
    }
}
