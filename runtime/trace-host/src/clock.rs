use std::io;
use std::time::{Duration, Instant};

use rustix::time::{clock_gettime, ClockId};

/// What reading the system's clock may cost. It's about 25 ns, but some virtual
/// machines make a system call of it, which is most of a microsecond.
const CHEAP: Duration = Duration::from_nanos(200);

/// How long the CPU's counter is held against the system's clock.
const COMPARED_FOR: Duration = Duration::from_millis(10);

/// What the records' times are read from.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    /// Whether it's the CPU's own counter, not the system's monotonic clock.
    pub cpu: bool,

    pub ticks_per_second: u64,
    pub now: fn() -> u64,
}

impl Clock {
    /// The system's monotonic clock. Where that's slow to read, the CPU's own
    /// counter, if both it and the system say it can be relied on.
    pub fn choose() -> Self {
        let monotonic = Self {
            cpu: false,
            ticks_per_second: 1_000_000_000,
            now: monotonic,
        };
        if cost(monotonic.now) <= CHEAP {
            return monotonic;
        }
        cpu::counter(true).unwrap_or(monotonic)
    }

    /// The CPU's own counter, whether or not the CPU says that it's steady.
    pub fn cpu() -> io::Result<Self> {
        let none = || io::Error::new(io::ErrorKind::Unsupported, "no CPU counter to read");
        cpu::counter(false).ok_or_else(none)
    }
}

/// What the quickest of a few readings takes, which nothing interrupted.
fn cost(now: fn() -> u64) -> Duration {
    const READINGS: u32 = 16;
    let batches = (0..8).map(|_| {
        let start = Instant::now();
        for _ in 0..READINGS {
            std::hint::black_box(now());
        }
        start.elapsed() / READINGS
    });
    batches.min().unwrap_or_default()
}

fn monotonic() -> u64 {
    let now = clock_gettime(ClockId::Monotonic);
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

/// This boot's id: two processes with the same one read the same clocks. Zero
/// when the system doesn't say.
pub fn boot_id() -> [u8; 16] {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id");
    let digits: String = id.unwrap_or_default().trim().replace('-', "");
    match u128::from_str_radix(&digits, 16) {
        Ok(id) if digits.len() == 32 => id.to_be_bytes(),
        _ => [0; 16],
    }
}

#[cfg(target_arch = "x86_64")]
mod cpu {
    use std::arch::x86_64::{__cpuid, _rdtsc};

    use super::*;

    /// The CPU's counter and how fast it counts. `None` if the system found that it
    /// can't be relied on, such as when the cores' counters differ, or, when it has
    /// to be `promised`, if the CPU doesn't say that it's steady. In a virtual
    /// machine it often doesn't, since moving to another host could change it.
    pub(super) fn counter(promised: bool) -> Option<Clock> {
        let listed = "/sys/devices/system/clocksource/clocksource0/available_clocksource";
        let listed = std::fs::read_to_string(listed).ok()?;
        if (promised && !is_steady()) || !listed.split_whitespace().any(|clock| clock == "tsc") {
            return None;
        }
        Some(Clock {
            cpu: true,
            ticks_per_second: speed()?,
            now,
        })
    }

    fn now() -> u64 {
        // SAFETY: every x86-64 CPU has it.
        unsafe { _rdtsc() }
    }

    /// Whether it counts at one speed, whatever the CPU's own.
    #[allow(unused_unsafe)] // Asking the CPU is only `unsafe` in older versions of Rust.
    fn is_steady() -> bool {
        const LAST: u32 = 0x8000_0000;
        const POWER: u32 = 0x8000_0007;
        // SAFETY: every x86-64 CPU has the instruction.
        unsafe { __cpuid(LAST).eax >= POWER && __cpuid(POWER).edx & (1 << 8) != 0 }
    }

    /// Ticks in a second, against the system's clock.
    fn speed() -> Option<u64> {
        let (from, ticks_from) = both();
        std::thread::sleep(COMPARED_FOR);
        let (to, ticks_to) = both();

        let nanos = u128::from(to.checked_sub(from).filter(|&nanos| nanos > 0)?);
        let ticks = u128::from(ticks_to.checked_sub(ticks_from)?);
        u64::try_from(ticks * 1_000_000_000 / nanos).ok()
    }

    /// One moment on both: the system's clock, and the counter halfway through the
    /// quickest of a few readings of it.
    fn both() -> (u64, u64) {
        let readings = (0..8).map(|_| {
            let before = now();
            let system = monotonic();
            let took = now().wrapping_sub(before);
            (took, (system, before + took / 2))
        });
        let quickest = readings.min_by_key(|(took, _)| *took);
        quickest.map_or((0, 0), |(_, both)| both)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The speed worked out holds over a longer time than it was worked out in.
        #[test]
        fn the_counters_speed_is_right() {
            let Some(counter) = counter(false) else {
                return;
            };
            let (from, ticks_from) = both();
            std::thread::sleep(Duration::from_millis(200));
            let (to, ticks_to) = both();

            let ticks = (ticks_to - ticks_from) as f64;
            let nanos = ticks * 1e9 / counter.ticks_per_second as f64;
            let off = nanos / (to - from) as f64 - 1.0;
            assert!(off.abs() < 0.002, "{off}");
        }
    }
}

#[cfg(not(target_arch = "x86_64"))]
mod cpu {
    pub(super) fn counter(_: bool) -> Option<super::Clock> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_is_chosen_that_moves_forward() {
        let clock = Clock::choose();
        assert!(clock.ticks_per_second > 0);

        let first = (clock.now)();
        std::thread::sleep(Duration::from_millis(1));
        assert!((clock.now)() > first);
    }

    #[test]
    fn this_boot_has_an_id() {
        assert_eq!(boot_id(), boot_id());
        assert_ne!(boot_id(), [0; 16]);
    }
}
