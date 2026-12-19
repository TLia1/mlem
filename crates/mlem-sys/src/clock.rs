//! The one clock: `CLOCK_MONOTONIC`, which systemd's `NotAfter=` counts in
//! too (docs/design/unlocking.md, "How systemd asks").

use std::time::Duration;

use rustix::time::{ClockId, clock_gettime};

/// The time since the machine started, not counting suspend.
pub fn monotonic() -> Duration {
    let now = clock_gettime(ClockId::Monotonic);
    // The kernel's clock never goes below 0, nor its nanoseconds above a second.
    Duration::new(u64::try_from(now.tv_sec).unwrap_or(0), u32::try_from(now.tv_nsec).unwrap_or(0))
}
