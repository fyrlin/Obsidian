// SPDX-License-Identifier: Apache-2.0

//! Converts kernel timestamps (time since boot) into wall-clock time.

use obsidian_core::Timestamp;
use rustix::time::{ClockId, Timespec, clock_gettime};

/// Converts "nanoseconds since boot" into [`Timestamp`]s.
///
/// The kernel probes and `/proc` measure time with the boot clock, which
/// keeps counting while the system is suspended. Wall-clock time is that plus
/// the moment the system booted, which is measured once at startup.
#[derive(Clone, Copy, Debug)]
pub struct BootClock {
    /// Wall-clock time at boot, in nanoseconds since the Unix epoch.
    boot_time_ns: i128,
}

impl BootClock {
    /// Measures the boot time from the system clocks.
    pub fn new() -> Self {
        let realtime = nanos(clock_gettime(ClockId::Realtime));
        let since_boot = nanos(clock_gettime(ClockId::Boottime));
        Self {
            boot_time_ns: realtime - since_boot,
        }
    }

    /// Converts nanoseconds since boot into a timestamp.
    pub fn timestamp(&self, since_boot_ns: u64) -> Timestamp {
        let nanos = self.boot_time_ns + i128::from(since_boot_ns);
        Timestamp::from_nanos(u64::try_from(nanos).unwrap_or(0))
    }
}

impl Default for BootClock {
    fn default() -> Self {
        Self::new()
    }
}

fn nanos(t: Timespec) -> i128 {
    i128::from(t.tv_sec) * 1_000_000_000 + i128::from(t.tv_nsec)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;

    #[test]
    fn now_since_boot_is_close_to_system_time() {
        let clock = BootClock::new();
        let since_boot = nanos(clock_gettime(ClockId::Boottime)) as u64;
        let converted = clock.timestamp(since_boot);
        let now = Timestamp::from(SystemTime::now());
        assert!(converted.abs_diff(now) < Duration::from_millis(100));
    }
}
