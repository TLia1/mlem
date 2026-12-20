//! How far the boot has come (docs/design/themes.md, "Progress"): compared
//! with the last boots of the same theme, not by the time that has passed.
//!
//! PID 1 says on Plymouth's socket when each service, mount and swap has
//! started (`U`), and never a target. Those are the milestones: in the
//! last boots, each was reached at some part of the whole boot, and this
//! boot is that far when it reaches it. Between two milestones, progress
//! goes on at the speed of the last boots. Near the end it slows down,
//! and when this boot is slower than those, it creeps on instead of
//! stopping. It never goes back.
//!
//! The times leave out what was spent waiting for a passphrase: the
//! caller's clock stands still meanwhile ([`crate::splash`]).

use std::collections::BTreeMap;

use crate::state::Boot;

/// Up to this far, progress is what the last boots say; beyond it, it
/// slows down, and comes ever closer to the end without reaching it: at
/// twice the time of the last boots it is at 0.97, at ten times at 0.995.
pub const EASE_FROM: f64 = 0.8;

/// When a milestone says that the boot is behind what is shown, progress
/// still moves, by this part of what is left in the time a whole boot took.
const CREEP: f64 = 0.25;

/// What the last boots of a theme say.
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    /// How long they took, in ms, on average.
    length: f64,
    /// Which part of the boot was over when each unit started, on average.
    units: BTreeMap<String, f64>,
}

impl Estimate {
    /// From the boots that showed `theme`. None without any: progress is
    /// not known on the first boot, nor on the first after the theme changed.
    pub fn new(boots: &[Boot], theme: &str) -> Option<Self> {
        let boots: Vec<&Boot> = boots.iter().filter(|boot| boot.theme == theme && boot.end_ms > 0).collect();
        if boots.is_empty() {
            return None;
        }
        let length = boots.iter().map(|boot| boot.end_ms as f64).sum::<f64>() / boots.len() as f64;
        let mut sums: BTreeMap<String, (f64, u32)> = BTreeMap::new();
        for boot in &boots {
            for (name, at) in &boot.units {
                let part = (*at as f64 / boot.end_ms as f64).min(1.0);
                let (sum, count) = sums.entry(name.clone()).or_default();
                *sum += part;
                *count += 1;
            }
        }
        let units = sums.into_iter().map(|(name, (sum, count))| (name, sum / f64::from(count))).collect();
        Some(Self { length, units })
    }
}

/// This boot's progress.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Progress {
    estimate: Option<Estimate>,
    /// The furthest milestone so far, and when it was reached, in ms.
    reached: (f64, u64),
    /// What was shown last, and when.
    shown: f64,
    at: u64,
}

impl Progress {
    pub fn new(estimate: Option<Estimate>) -> Self {
        Self { estimate, ..Self::default() }
    }

    pub fn known(&self) -> bool {
        self.estimate.is_some()
    }

    /// PID 1 says the unit has started, `at` ms into the boot.
    pub fn reached(&mut self, unit: &str, at: u64) {
        let Some(part) = self.estimate.as_ref().and_then(|estimate| estimate.units.get(unit)) else { return };
        if *part > self.reached.0 {
            self.reached = (*part, at);
        }
    }

    /// Progress at `at` ms into the boot, from 0 to 1, and never less than
    /// it was. Always 0 when it is not known.
    pub fn at(&mut self, at: u64) -> f32 {
        let Some(estimate) = &self.estimate else { return 0.0 };
        let (part, since) = self.reached;
        let raw = part + at.saturating_sub(since) as f64 / estimate.length;
        let passed = at.saturating_sub(self.at) as f64;
        let creep = self.shown + (1.0 - self.shown) * CREEP * passed / estimate.length;
        self.shown = self.shown.max(eased(raw)).max(creep).min(1.0);
        self.at = self.at.max(at);
        self.shown as f32
    }
}

/// Goes on as it is up to [`EASE_FROM`], and ever more slowly after it,
/// without a bend: what is left shrinks as 1/t, which a theme can still
/// show moving after many times the usual length of a boot.
fn eased(raw: f64) -> f64 {
    if raw <= EASE_FROM {
        return raw.max(0.0);
    }
    let rest = 1.0 - EASE_FROM;
    1.0 - rest / (1.0 + (raw - EASE_FROM) / rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boot(theme: &str, end_ms: u64, units: &[(&str, u64)]) -> Boot {
        Boot {
            theme: theme.to_owned(),
            waiting_ms: 0,
            end_ms,
            units: units.iter().map(|(name, at)| ((*name).to_owned(), *at)).collect(),
        }
    }

    #[test]
    fn without_earlier_boots_of_the_theme_it_is_not_known() {
        let boots = [boot("rise", 4000, &[])];
        assert_eq!(Estimate::new(&boots, "default"), None);
        let mut progress = Progress::new(None);
        assert!(!progress.known());
        progress.reached("sysroot.mount", 100);
        assert_eq!(progress.at(5000), 0.0);
    }

    #[test]
    fn a_boot_like_the_last_ones_goes_with_them() {
        let boots = [
            boot("default", 4000, &[("sysroot.mount", 1000), ("dbus.service", 3000)]),
            boot("default", 6000, &[("sysroot.mount", 1500), ("dbus.service", 4500)]),
        ];
        let mut progress = Progress::new(Estimate::new(&boots, "default"));
        assert!(progress.known());
        assert!((progress.at(1000) - 0.2).abs() < 0.01, "a fifth of 5 s");
        progress.reached("sysroot.mount", 1250);
        assert!((progress.at(1250) - 0.25).abs() < 0.01);
        progress.reached("dbus.service", 3750);
        assert!((progress.at(3750) - 0.75).abs() < 0.01);
    }

    #[test]
    fn a_fast_boot_jumps_ahead_and_a_slow_one_creeps_on() {
        let boots = [boot("default", 4000, &[("sysroot.mount", 2000)])];
        let mut fast = Progress::new(Estimate::new(&boots, "default"));
        fast.reached("sysroot.mount", 500);
        assert!((fast.at(500) - 0.5).abs() < 0.01);

        let mut slow = Progress::new(Estimate::new(&boots, "default"));
        let mut last = 0.0;
        for at in (0..60_000).step_by(100) {
            let now = slow.at(at);
            assert!(now >= last && now < 1.0, "{now} after {last} at {at} ms");
            if at > 3000 {
                assert!(now > last, "it never stops: {now} at {at} ms");
            }
            last = now;
        }
        // The unit that comes late does not move it back.
        slow.reached("sysroot.mount", 60_000);
        assert!(slow.at(60_000) >= last);
    }
}
