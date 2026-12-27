use alloc::vec::Vec;

/// Where a trace is written: a word of 8 bytes at a time, since everything in
/// one is a multiple of that long.
pub trait Words {
    /// The next 8 bytes: `word`'s, little-endian.
    fn word(&mut self, word: u64);
}

impl Words for Vec<u8> {
    fn word(&mut self, word: u64) {
        self.extend_from_slice(&word.to_le_bytes());
    }
}

/// `len` with its padding.
pub(super) const fn padded(len: usize) -> usize {
    (len + 7) & !7
}

/// Puts bytes of any length together into words.
pub(super) struct Packer<'w, S> {
    out: &'w mut S,
    word: u64,
    filled: u32,
}

impl<'w, S: Words> Packer<'w, S> {
    pub(super) fn new(out: &'w mut S) -> Self {
        Self {
            out,
            word: 0,
            filled: 0,
        }
    }

    pub(super) fn bytes(&mut self, mut bytes: &[u8]) {
        // Up to the end of a word already begun.
        while self.filled != 0 {
            let Some((&byte, rest)) = bytes.split_first() else {
                return;
            };
            self.byte(byte);
            bytes = rest;
        }

        let mut whole = bytes.chunks_exact(8);
        for chunk in &mut whole {
            let mut word = [0; 8];
            word.copy_from_slice(chunk);
            self.out.word(u64::from_le_bytes(word));
        }
        for &byte in whole.remainder() {
            self.byte(byte);
        }
    }

    fn byte(&mut self, byte: u8) {
        self.word |= u64::from(byte) << (8 * self.filled);
        self.filled += 1;
        if self.filled == 8 {
            self.out.word(self.word);
            self.word = 0;
            self.filled = 0;
        }
    }

    /// Write what's left, padded with zeros.
    pub(super) fn finish(self) {
        if self.filled != 0 {
            self.out.word(self.word);
        }
    }
}
