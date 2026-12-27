use super::record::text;
use super::words::{padded, Packer, Words};

/// `COTRACE`, then the format's version.
const MAGIC: [u8; 8] = *b"COTRACE\x01";

/// The header's length without its texts.
const FIXED: usize = 72;

/// Which clock a trace's times are from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Clock {
    /// None: only the order is known.
    None,

    /// The system's monotonic clock, in nanoseconds.
    Monotonic,

    /// The CPU's own counter.
    Cpu,

    /// A simulation's.
    Simulated,
}

impl Clock {
    fn code(self) -> u8 {
        match self {
            Clock::None => 0,
            Clock::Monotonic => 1,
            Clock::Cpu => 2,
            Clock::Simulated => 3,
        }
    }
}

/// What a trace says about itself, before its records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header<'a> {
    /// Whether it starts a region of shared memory, not a file.
    pub region: bool,

    /// Whether the trace may hold payloads: a warning for whoever shares it.
    pub payloads: bool,

    /// The process's id.
    pub process: u32,

    pub clock: Clock,

    /// Two traces with the same clock and the same id compare directly: the
    /// boot's id, on Linux. Zero when unknown.
    pub clock_id: [u8; 16],

    /// How fast the clock counts. Zero when unknown.
    pub ticks_per_second: u64,

    /// The clock, as this is written.
    pub started: u64,

    /// The same moment, in nanoseconds since 1970 (UTC). Zero when unknown.
    pub started_unix: u64,

    pub runtime: &'a str,

    pub runtime_version: &'a str,

    /// The program's name, to tell it from others: `None` when unknown, which an
    /// empty one reads as.
    pub program: Option<&'a str>,
}

impl Header<'_> {
    /// How many bytes [`write`](Self::write) writes.
    pub fn encoded_len(&self) -> usize {
        let texts = self.texts();
        FIXED + padded(texts.iter().map(|text| text.len()).sum())
    }

    /// What follows the fixed part, in this order.
    fn texts(&self) -> [&str; 3] {
        let program = self.program.unwrap_or_default();
        [self.runtime, self.runtime_version, program].map(text)
    }

    pub fn write<S: Words>(&self, out: &mut S) {
        let texts = self.texts();
        let flags = u32::from(self.region) | u32::from(self.payloads) << 1;

        let mut out = Packer::new(out);
        out.bytes(&MAGIC);
        out.bytes(&(self.encoded_len() as u32).to_le_bytes());
        out.bytes(&flags.to_le_bytes());
        out.bytes(&self.process.to_le_bytes());
        out.bytes(&[self.clock.code(), 0, 0, 0]);
        out.bytes(&self.clock_id);
        out.bytes(&self.ticks_per_second.to_le_bytes());
        out.bytes(&self.started.to_le_bytes());
        out.bytes(&self.started_unix.to_le_bytes());
        for text in texts {
            out.bytes(&(text.len() as u16).to_le_bytes());
        }
        out.bytes(&[0; 2]);
        for text in texts {
            out.bytes(text.as_bytes());
        }
        out.finish();
    }
}
