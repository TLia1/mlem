//! The outputs: every connected monitor of every card, each with two
//! buffers (docs/design/rendering.md, "Finding the screens").
//!
//! The state machine knows an output by its [`OutputId`]; this knows which
//! card and which CRTC that is. Cards come and go with uevents: simpledrm's
//! goes away when the real driver arrives (docs/development/milestones.md,
//! "Watch out").

use std::io;
use std::time::Duration;

use mlem_core::OutputId;
use mlem_sys::Dir;
use mlem_sys::drm::control::crtc;
use mlem_sys::kms::{Canvas, Card, CommitError, Screen};
use mlem_sys::poller::Poller;

use crate::log::{info, warning};

/// How long a frame may take to reach the screen before Mlem stops
/// waiting for the kernel to say so.
const FLIP_TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Debug)]
struct Output {
    id: OutputId,
    screen: Screen,
}

#[derive(Debug)]
pub struct CardEntry {
    /// `dri/cardN`.
    pub name: String,
    pub card: Card,
    pub token: u64,
    outputs: Vec<Output>,
}

#[derive(Debug, Default)]
pub struct Outputs {
    cards: Vec<CardEntry>,
    next_id: u32,
    /// Frames on their way to the screen, and until when to wait for them.
    pending: Vec<(OutputId, Duration)>,
    /// The size a dark output is lit with, if it can be: simpledrm's when
    /// the real driver takes over, or what Catnip says it left
    /// (docs/design/handoff.md, rule 2). None once a real driver's output is
    /// lit: that one has the firmware's picture, and the dark ones get their
    /// preferred mode (rule 4).
    keep: Option<(u16, u16)>,
    /// A lit output has settled `keep`: what Catnip says no longer counts.
    keep_seen: bool,
}

/// An output that [`Outputs`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Added {
    pub id: OutputId,
    pub size: (u32, u32),
    /// It shows nothing: a driver that took over left its CRTC off.
    pub dark: bool,
}

impl Outputs {
    /// Opens `dri/cardN` and returns its card and its outputs. `master`
    /// says whether Mlem holds the display, and keeps the card's master.
    pub fn add_card(&mut self, dev: &Dir, name: &str, token: u64, master: bool) -> io::Result<Vec<Added>> {
        if self.cards.iter().any(|entry| entry.name == name) {
            return Ok(Vec::new());
        }
        let card = Card::open(dev, name)?;
        let mut entry = CardEntry { name: name.to_owned(), card, token, outputs: Vec::new() };
        info!("card {name}: {}", entry.card.driver());
        let added = self.find_heads(&mut entry);
        let master_result = if master { entry.card.take_master() } else { entry.card.drop_master() };
        if let Err(e) = master_result {
            warning!("card {name}: cannot {} master: {e}", if master { "take" } else { "give up" });
        }
        self.cards.push(entry);
        Ok(added)
    }

    pub fn card(&self, token: u64) -> Option<&CardEntry> {
        self.cards.iter().find(|entry| entry.token == token)
    }

    /// The size dark outputs are lit with until a lit one says otherwise.
    pub fn keep_size(&mut self, size: (u32, u32)) {
        if !self.keep_seen {
            self.keep = Some((size.0.try_into().unwrap_or(u16::MAX), size.1.try_into().unwrap_or(u16::MAX)));
        }
    }

    /// An output's size.
    pub fn size(&self, id: OutputId) -> Option<(u32, u32)> {
        let (card, output) = self.find(id)?;
        Some(self.cards[card].outputs[output].screen.head().size())
    }

    /// Every output, with its size, and whether it is `simpledrm`'s.
    pub fn all(&self) -> Vec<(OutputId, (u32, u32), bool)> {
        let outputs = self.cards.iter().flat_map(|entry| &entry.outputs);
        outputs.map(|output| (output.id, output.screen.head().size(), output.screen.head().simple)).collect()
    }

    /// Forgets a card that has gone, with its outputs; returns its token.
    pub fn remove_card(&mut self, name: &str) -> Option<(u64, Vec<OutputId>)> {
        let index = self.cards.iter().position(|entry| entry.name == name)?;
        let entry = self.cards.remove(index);
        info!("card {name} has gone");
        let ids: Vec<OutputId> = entry.outputs.iter().map(|output| output.id).collect();
        self.pending.retain(|(id, _)| !ids.contains(id));
        for output in entry.outputs {
            output.screen.close(&entry.card, false);
        }
        Some((entry.token, ids))
    }

    /// A card said that its connectors changed: a monitor came or went.
    pub fn rescan(&mut self, name: &str) -> (Vec<Added>, Vec<OutputId>) {
        let Some(index) = self.cards.iter().position(|entry| entry.name == name) else { return Default::default() };
        let mut entry = self.cards.remove(index);
        let heads = match entry.card.heads(self.keep) {
            Ok(heads) => heads,
            Err(e) => {
                warning!("card {name}: {e}");
                self.cards.insert(index, entry);
                return Default::default();
            }
        };
        let mut removed = Vec::new();
        let outputs = std::mem::take(&mut entry.outputs);
        for output in outputs {
            if heads.iter().any(|head| head.connector == output.screen.head().connector) {
                entry.outputs.push(output);
            } else {
                info!("output {} ({}) is disconnected", output.id.0, output.screen.head().name);
                removed.push(output.id);
                output.screen.close(&entry.card, false);
            }
        }
        self.pending.retain(|(id, _)| !removed.contains(id));
        let added = self.find_heads(&mut entry);
        self.cards.insert(index, entry);
        (added, removed)
    }

    /// Makes a screen of every connected head that has none yet.
    fn find_heads(&mut self, entry: &mut CardEntry) -> Vec<Added> {
        let heads = match entry.card.heads(self.keep) {
            Ok(heads) => heads,
            Err(e) => {
                warning!("card {}: cannot read its outputs: {e}", entry.name);
                return Vec::new();
            }
        };
        if heads.iter().any(|head| head.lit && !head.simple) {
            self.keep = None;
            self.keep_seen = true;
        }
        let mut added = Vec::new();
        for head in heads {
            if entry.outputs.iter().any(|output| output.screen.head().connector == head.connector) {
                continue;
            }
            let (width, height) = head.size();
            if head.lit && !self.keep_seen {
                self.keep = Some(head.mode.size());
                self.keep_seen = true;
            }
            let dark = !head.lit;
            if dark && let Some((keep_width, keep_height)) = self.keep.filter(|keep| *keep != head.mode.size()) {
                // The picture changes size here: Mlem does not scale (docs/design/handoff.md, "Rules").
                info!("{} offers no {keep_width}x{keep_height} mode: lit at its preferred one", head.name);
            }
            let description = format!(
                "{} {width}x{height}@{}, {}{}",
                head.name,
                head.mode.vrefresh(),
                if head.lit { "lit" } else { "dark" },
                if head.simple { ", simpledrm" } else { "" },
            );
            match Screen::new(&entry.card, head) {
                Ok(screen) => {
                    let id = OutputId(self.next_id);
                    self.next_id += 1;
                    info!("output {}: {description} on {}", id.0, entry.name);
                    entry.outputs.push(Output { id, screen });
                    added.push(Added { id, size: (width, height), dark });
                }
                Err(e) => warning!("{description} on {}: no buffers: {e}", entry.name),
            }
        }
        added
    }

    /// Draws a frame with `paint` and shows it. Returns whether the frame
    /// is on screen already; if not, [`Self::flips`] will say when it is.
    /// An output that refuses it is forgotten.
    pub fn draw(&mut self, id: OutputId, now: Duration, paint: impl FnOnce(Canvas<'_>)) -> Result<bool, ()> {
        let Some((card_index, output_index)) = self.find(id) else { return Err(()) };
        let entry = &mut self.cards[card_index];
        let output = &mut entry.outputs[output_index];
        paint(output.screen.back());
        let first = !output.screen.shown();
        match output.screen.commit(&entry.card) {
            Ok(committed) => {
                // Only the first: the number of frames would tell how much was typed.
                if first {
                    info!(
                        "output {}: first frame, framebuffer {}, {}",
                        id.0,
                        committed.framebuffer,
                        if committed.mode_set { "with a mode-set" } else { "without a mode-set" }
                    );
                    let head = output.screen.head();
                    if committed.mode_set && !head.mode_set_is_free() {
                        info!(
                            "{} was lit, and its driver takes no frame without a mode-set: a black moment",
                            head.name
                        );
                    }
                }
                if committed.event {
                    self.pending.push((id, now + FLIP_TIMEOUT));
                }
                Ok(!committed.event)
            }
            // Somebody else is master: the frame waits until Mlem is again
            // (docs/design/handoff.md, "Watch out").
            Err(CommitError::NotMaster) => {
                info!("output {} ({}): not master, no frame", id.0, output.screen.head().name);
                Ok(true)
            }
            Err(e) => {
                warning!("output {} ({}): no frame: {e}; it keeps what it shows", id.0, output.screen.head().name);
                let gone = matches!(e, CommitError::Gone);
                let output = entry.outputs.remove(output_index);
                output.screen.close(&entry.card, !gone);
                Err(())
            }
        }
    }

    /// The outputs of a card whose frames have reached the screen.
    pub fn flips(&mut self, token: u64) -> Vec<OutputId> {
        let Some(entry) = self.cards.iter().find(|entry| entry.token == token) else { return Vec::new() };
        let crtcs: Vec<crtc::Handle> = match entry.card.flips() {
            Ok(crtcs) => crtcs,
            Err(e) => {
                warning!("card {}: {e}", entry.name);
                Vec::new()
            }
        };
        let ids: Vec<OutputId> = entry
            .outputs
            .iter()
            .filter(|output| crtcs.contains(&output.screen.head().crtc))
            .map(|output| output.id)
            .collect();
        self.pending.retain(|(id, _)| !ids.contains(id));
        ids
    }

    /// Frames whose event never came: taken to be on screen.
    pub fn overdue(&mut self, now: Duration) -> Vec<OutputId> {
        let (overdue, waiting) = self.pending.drain(..).partition(|(_, until)| *until <= now);
        self.pending = waiting;
        overdue
            .into_iter()
            .map(|(id, _): (OutputId, Duration)| {
                warning!("output {}: no page-flip event after {} ms", id.0, FLIP_TIMEOUT.as_millis());
                id
            })
            .collect()
    }

    /// Waits, at most `within`, for the frames on their way to reach the
    /// screen: `deactivate` finishes the flip before it gives up master
    /// (docs/design/handoff.md, rule 7). Returns the outputs whose frame came.
    pub fn finish_flips(&mut self, within: Duration) -> Vec<OutputId> {
        let mut done = Vec::new();
        let until = mlem_sys::clock::monotonic() + within;
        while !self.pending.is_empty() {
            let now = mlem_sys::clock::monotonic();
            if now >= until {
                warning!("{} frames had not reached the screen after {} ms", self.pending.len(), within.as_millis());
                break;
            }
            let Ok(poller) = Poller::new() else { break };
            let waiting: Vec<u64> = self
                .cards
                .iter()
                .filter(|entry| entry.outputs.iter().any(|output| self.pending.iter().any(|(id, _)| *id == output.id)))
                .map(|entry| entry.token)
                .collect();
            for entry in self.cards.iter().filter(|entry| waiting.contains(&entry.token)) {
                let _ = poller.add(&entry.card, entry.token);
            }
            let Ok(ready) = poller.wait(Some(until - now)) else { break };
            for token in ready {
                done.extend(self.flips(token));
            }
        }
        done
    }

    /// Every output Mlem has drawn on: its connector's name and its size.
    pub fn shown(&self) -> Vec<(OutputId, String, (u32, u32))> {
        let screens = self.cards.iter().flat_map(|entry| &entry.outputs).filter(|output| output.screen.shown());
        screens.map(|output| (output.id, output.screen.head().name.clone(), output.screen.head().size())).collect()
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        self.pending.iter().map(|(_, until)| *until).min()
    }

    /// Takes or gives up master of every card. After somebody else had it,
    /// every output gets a full commit again.
    pub fn master(&mut self, take: bool) {
        self.pending.clear();
        for entry in &mut self.cards {
            let result = if take { entry.card.take_master() } else { entry.card.drop_master() };
            match result {
                Ok(()) => info!("card {}: {} master", entry.name, if take { "took" } else { "gave up" }),
                Err(e) => warning!("card {}: cannot {} master: {e}", entry.name, if take { "take" } else { "give up" }),
            }
            if take {
                for output in &mut entry.outputs {
                    output.screen.forget_shown();
                }
            }
        }
    }

    /// Lets go of every buffer. With `keep`, what Mlem shows stays on
    /// screen until somebody else shows something (CLOSEFB).
    pub fn close_all(&mut self, keep: bool) {
        self.pending.clear();
        for entry in &mut self.cards {
            for output in entry.outputs.drain(..) {
                info!("output {}: closed{}", output.id.0, if keep { ", its frame kept" } else { "" });
                output.screen.close(&entry.card, keep);
            }
        }
    }

    fn find(&self, id: OutputId) -> Option<(usize, usize)> {
        self.cards.iter().enumerate().find_map(|(card_index, entry)| {
            entry.outputs.iter().position(|output| output.id == id).map(|output_index| (card_index, output_index))
        })
    }
}
