use crate::bytes::Fields;

/// `COTRACE`, then the format's version.
pub(crate) const MAGIC: [u8; 8] = *b"COTRACE\x01";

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

    /// One this reader doesn't know.
    Unknown(u8),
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

    /// Two traces with the same clock and the same id compare directly. Zero when
    /// unknown.
    pub clock_id: [u8; 16],

    /// How fast the clock counts. Zero when unknown.
    pub ticks_per_second: u64,

    /// The clock, when the trace started.
    pub started: u64,

    /// The same moment, in nanoseconds since 1970 (UTC). Zero when unknown.
    pub started_unix: u64,

    pub runtime: &'a str,

    pub runtime_version: &'a str,

    /// The program's name: its executable's, or what it says it is. `None` when
    /// unknown.
    pub program: Option<&'a str>,
}

impl<'a> Header<'a> {
    /// The header `bytes` start with, and what follows it: a file's records. `None`
    /// when they don't start with a whole one of this version.
    pub fn read(bytes: &'a [u8]) -> Option<(Self, &'a [u8])> {
        let len = encoded_len(bytes)?;
        let (header, rest) = bytes.split_at_checked(len)?;

        let mut fields = Fields(&header[12..]);
        let flags = fields.u32()?;
        let process = fields.u32()?;
        let [clock, ..] = fields.array::<4>()?;
        let clock_id = fields.array()?;
        let (ticks_per_second, started, started_unix) =
            (fields.u64()?, fields.u64()?, fields.u64()?);
        let (name, version, program) = (fields.u16()?, fields.u16()?, fields.u16()?);
        fields.take(2)?;

        let header = Self {
            region: flags & 1 != 0,
            payloads: flags & 2 != 0,
            process,
            clock: match clock {
                0 => Clock::None,
                1 => Clock::Monotonic,
                2 => Clock::Cpu,
                3 => Clock::Simulated,
                other => Clock::Unknown(other),
            },
            clock_id,
            ticks_per_second,
            started,
            started_unix,
            runtime: fields.text(name)?,
            runtime_version: fields.text(version)?,
            program: Some(fields.text(program)?).filter(|name| !name.is_empty()),
        };
        Some((header, rest))
    }

    /// The nanoseconds from when the trace started to `time`, negative before it.
    /// `None` when the clock's speed isn't known.
    pub fn since_start(&self, time: u64) -> Option<i64> {
        if self.ticks_per_second == 0 {
            return None;
        }
        let ticks = i128::from(time) - i128::from(self.started);
        i64::try_from(ticks * 1_000_000_000 / i128::from(self.ticks_per_second)).ok()
    }
}

/// The length a header says it has, from its first 12 bytes. `None` when it's not
/// one, or can't be that long.
pub(crate) fn encoded_len(bytes: &[u8]) -> Option<usize> {
    let mut fields = Fields(bytes);
    if fields.array()? != MAGIC {
        return None;
    }
    let len = fields.u32()? as usize;
    (len >= FIXED && len % 8 == 0).then_some(len)
}
