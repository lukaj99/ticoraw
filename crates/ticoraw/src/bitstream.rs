//! MSB-first bit reader for JPEG XS entropy data (no byte stuffing).
//!
//! This stage module is public for testing and advanced use; its API may change in minor
//! releases.

use crate::error::{Result, TicoError};

/// Reads bit fields MSB first from a byte slice; every read is bounds-checked.
#[derive(Debug, Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    /// Next unread byte index in `data`.
    byte_pos: usize,
    /// MSB-aligned bit buffer; valid bits occupy the top `bits_in_buf` positions.
    buf: u64,
    /// Number of valid bits currently in `buf` (`0..=64`).
    bits_in_buf: u32,
    /// Bit position one past the last readable bit.
    end: usize,
}

impl<'a> BitReader<'a> {
    /// A reader positioned at the first bit of `data`.
    #[must_use]
    pub fn new(data: &'a [u8]) -> Self {
        let mut r = Self {
            data,
            byte_pos: 0,
            buf: 0,
            bits_in_buf: 0,
            end: data.len() * 8,
        };
        r.refill();
        r
    }

    /// Maintains the invariant that `bits_in_buf >= 32` whenever at least 32 bits remain in
    /// `data` (otherwise all remaining bytes of `data` are in `buf`).
    #[inline]
    fn refill(&mut self) {
        while self.bits_in_buf <= 32 && self.byte_pos + 4 <= self.data.len() {
            let b = &self.data[self.byte_pos..self.byte_pos + 4];
            let word = u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
            self.buf |= word << (32 - self.bits_in_buf);
            self.bits_in_buf += 32;
            self.byte_pos += 4;
        }
        while self.bits_in_buf <= 56 && self.byte_pos < self.data.len() {
            let byte = u64::from(self.data[self.byte_pos]);
            self.buf |= byte << (56 - self.bits_in_buf);
            self.bits_in_buf += 8;
            self.byte_pos += 1;
        }
    }

    /// Bits consumed so far.
    #[inline]
    #[must_use]
    pub fn bit_pos(&self) -> usize {
        self.byte_pos * 8 - self.bits_in_buf as usize
    }

    /// Bytes consumed so far, counting a partly read byte as consumed.
    #[inline]
    #[must_use]
    pub fn byte_pos(&self) -> usize {
        self.bit_pos().div_ceil(8)
    }

    /// Bits left before the end of the data.
    #[inline]
    #[must_use]
    pub fn remaining_bits(&self) -> usize {
        self.end.saturating_sub(self.bit_pos())
    }

    /// Peeks up to 32 bits; bits past the end read as zero.
    #[inline]
    #[must_use]
    pub fn peek(&self, n: u32) -> u32 {
        debug_assert!(n <= 32);
        if n == 0 {
            return 0;
        }
        (self.buf >> (64 - n)) as u32
    }

    /// Reads an `n`-bit unsigned field (`n <= 32`).
    ///
    /// # Errors
    ///
    /// [`TicoError::Truncated`] when fewer than `n` bits remain.
    #[inline]
    pub fn read(&mut self, n: u32) -> Result<u32> {
        debug_assert!(n <= 32);
        if n == 0 {
            return Ok(0);
        }
        if self.bits_in_buf < n {
            return Err(TicoError::Truncated {
                what: "bitstream",
                offset: self.bit_pos() / 8,
            });
        }
        let v = (self.buf >> (64 - n)) as u32;
        self.buf <<= n;
        self.bits_in_buf -= n;
        if self.bits_in_buf < 32 {
            self.refill();
        }
        Ok(v)
    }

    /// Reads one bit.
    ///
    /// # Errors
    ///
    /// [`TicoError::Truncated`] at the end of the data.
    #[inline]
    pub fn bit(&mut self) -> Result<bool> {
        Ok(self.read(1)? == 1)
    }

    /// Counts `1` bits up to and including a terminating `0`, failing past `max`.
    ///
    /// # Errors
    ///
    /// [`TicoError::Entropy`] when the code is longer than `max`; [`TicoError::Truncated`]
    /// when the data ends before the terminating `0`.
    #[inline]
    pub fn unary(&mut self, max: u32) -> Result<u32> {
        let mut n = 0;
        loop {
            let ones = self.peek(32).leading_ones();
            if ones < 32 {
                let take = n + ones;
                if take > max {
                    return Err(TicoError::Entropy(format!("unary code longer than {max}")));
                }
                if ones + 1 > self.bits_in_buf {
                    return Err(TicoError::Truncated {
                        what: "unary code",
                        offset: self.bit_pos() / 8,
                    });
                }
                self.buf <<= ones + 1;
                self.bits_in_buf -= ones + 1;
                if self.bits_in_buf < 32 {
                    self.refill();
                }
                return Ok(take);
            }
            if self.bits_in_buf < 32 {
                return Err(TicoError::Truncated {
                    what: "unary code",
                    offset: self.bit_pos() / 8,
                });
            }
            n += 32;
            self.buf <<= 32;
            self.bits_in_buf -= 32;
            self.refill();
            if n > max {
                return Err(TicoError::Entropy(format!("unary code longer than {max}")));
            }
        }
    }

    /// Advances to the next byte boundary (no-op when already aligned).
    #[inline]
    pub fn align(&mut self) {
        let rem = self.bits_in_buf & 7;
        if rem != 0 {
            self.buf <<= rem;
            self.bits_in_buf -= rem;
            if self.bits_in_buf < 32 {
                self.refill();
            }
        }
    }

    /// Skips `bits` bits.
    ///
    /// # Errors
    ///
    /// [`TicoError::Truncated`] when fewer than `bits` bits remain.
    #[inline]
    pub fn skip(&mut self, bits: usize) -> Result<()> {
        let pos = self.bit_pos();
        if pos + bits > self.end {
            return Err(TicoError::Truncated {
                what: "bitstream skip",
                offset: pos / 8,
            });
        }
        if bits <= self.bits_in_buf as usize {
            let b = bits as u32;
            if b == 64 {
                self.buf = 0;
            } else if b > 0 {
                self.buf <<= b;
            }
            self.bits_in_buf -= b;
            if self.bits_in_buf < 32 {
                self.refill();
            }
        } else {
            let target = pos + bits;
            self.byte_pos = target / 8;
            self.buf = 0;
            self.bits_in_buf = 0;
            self.refill();
            let rem = (target & 7) as u32;
            if rem != 0 {
                self.buf <<= rem;
                self.bits_in_buf -= rem;
                if self.bits_in_buf < 32 {
                    self.refill();
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_msb_first() {
        let mut r = BitReader::new(&[0b1011_0010, 0xFF, 0x00]);
        assert_eq!(r.read(0).unwrap(), 0);
        assert_eq!(r.read(1).unwrap(), 1);
        assert_eq!(r.read(3).unwrap(), 0b011);
        assert_eq!(r.read(8).unwrap(), 0b0010_1111);
        r.align();
        assert_eq!(r.byte_pos(), 2);
        assert_eq!(r.read(8).unwrap(), 0);
        assert!(r.read(1).is_err());
    }

    #[test]
    fn unary_counts_ones() {
        let mut r = BitReader::new(&[0b1110_0110, 0xFF, 0xFF, 0xFF, 0xFF, 0b1000_0000]);
        assert_eq!(r.unary(40).unwrap(), 3);
        assert_eq!(r.unary(40).unwrap(), 0);
        assert_eq!(r.unary(40).unwrap(), 2);
        assert_eq!(r.unary(40).unwrap(), 33);
        assert!(BitReader::new(&[0xFF]).unary(4).is_err());
        assert!(BitReader::new(&[0xFF]).unary(10).is_err());
    }

    #[test]
    fn skip_and_align_across_words() {
        let data = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x12, 0x34];
        let mut r = BitReader::new(&data);
        assert_eq!(r.read(3).unwrap(), 0b101);
        r.skip(37).unwrap(); // 3 + 37 = 40 bits = 5 bytes
        assert_eq!(r.bit_pos(), 40);
        assert_eq!(r.read(8).unwrap(), 0xFF);
        assert_eq!(r.read(4).unwrap(), 0x1);
        r.align();
        assert_eq!(r.byte_pos(), 7);
        assert_eq!(r.read(8).unwrap(), 0x34);
        assert!(r.skip(1).is_err());
    }
}
