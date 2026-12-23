//! The two compression methods of WIM files, XPRESS with Huffman codes and LZX. Every chunk is
//! packed on its own, so a chunk is also the whole window.

use super::damaged;
use crate::RustyRarError;

type Result<T> = std::result::Result<T, RustyRarError>;

/// Bits come in little-endian 16-bit words, the highest bit first. Behind the end are zeros.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    buffer: u32,
    count: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0, buffer: 0, count: 0 }
    }

    /// Have at least `n` bits (up to 16) in the buffer.
    fn need(&mut self, n: u32) {
        if self.count < n {
            let word = match self.data.get(self.at..self.at + 2) {
                Some(w) => u16::from_le_bytes([w[0], w[1]]),
                None => 0,
            };
            self.at += 2;
            self.buffer |= u32::from(word) << (16 - self.count);
            self.count += 16;
        }
    }

    fn take(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.need(n);
        let bits = self.buffer >> (32 - n);
        self.skip(n);
        bits
    }

    fn skip(&mut self, n: u32) {
        self.buffer <<= n;
        self.count -= n;
    }

    /// The next byte that is not in the buffer yet.
    fn byte(&mut self) -> Result<u8> {
        let byte = self.data.get(self.at).ok_or_else(|| damaged("packed data is cut short"))?;
        self.at += 1;
        Ok(*byte)
    }

    fn check(&self) -> Result<()> {
        // A decoder may look a little ahead, but not live from the zeros behind the end.
        if self.at > self.data.len() + 4 {
            return Err(damaged("packed data is cut short"));
        }
        Ok(())
    }
}

const FAST: u32 = 10;
const MAX_CODE: usize = 16;

/// A canonical Huffman code.
struct Codes {
    /// By the next `FAST` bits: symbol << 4 | length; 0 for longer codes.
    fast: Vec<u16>,
    /// By length: the first code behind those of that length, left-aligned in 16 bits, and what
    /// to add to a code to get its place in `symbols`.
    ends: [u32; MAX_CODE + 1],
    first: [(u32, u32); MAX_CODE + 1],
    symbols: Vec<u16>,
}

impl Codes {
    fn new(lengths: &[u8]) -> Result<Self> {
        let mut counts = [0u32; MAX_CODE + 1];
        for &len in lengths {
            counts[usize::from(len)] += 1;
        }
        counts[0] = 0;
        let mut ends = [0u32; MAX_CODE + 1];
        let mut first = [(0, 0); MAX_CODE + 1];
        let (mut code, mut index) = (0u32, 0u32);
        for len in 1..=MAX_CODE {
            code <<= 1;
            first[len] = (code, index);
            code += counts[len];
            index += counts[len];
            if code > 1 << len {
                return Err(damaged("a Huffman code is wrong"));
            }
            ends[len] = code << (MAX_CODE - len);
        }
        let mut next = first.map(|f| f.1);
        let mut symbols = vec![0u16; index as usize];
        for (symbol, &len) in lengths.iter().enumerate().filter(|(_, len)| **len > 0) {
            let place = &mut next[usize::from(len)];
            symbols[*place as usize] = symbol as u16;
            *place += 1;
        }
        let mut fast = vec![0u16; 1 << FAST];
        for len in 1..=FAST {
            let (start, index) = first[len as usize];
            for i in 0..counts[len as usize] {
                let from = ((start + i) << (FAST - len)) as usize;
                let entry = symbols[(index + i) as usize] << 4 | len as u16;
                fast[from..from + (1 << (FAST - len))].fill(entry);
            }
        }
        Ok(Self { fast, ends, first, symbols })
    }

    fn read(&self, bits: &mut Bits) -> Result<usize> {
        bits.need(16);
        let entry = self.fast[(bits.buffer >> (32 - FAST)) as usize];
        if entry != 0 {
            bits.skip(u32::from(entry & 15));
            return Ok(usize::from(entry >> 4));
        }
        let code = bits.buffer >> 16;
        for len in 1..=MAX_CODE {
            if code < self.ends[len] {
                let (start, index) = self.first[len];
                bits.skip(len as u32);
                let at = index + (code >> (MAX_CODE - len)) - start;
                return Ok(usize::from(self.symbols[at as usize]));
            }
        }
        Err(damaged("an unknown Huffman code"))
    }
}

/// Repeat what was written `offset` bytes ago.
fn repeat(out: &mut Vec<u8>, offset: usize, len: usize, size: usize) -> Result<()> {
    if offset == 0 || offset > out.len() || len > size - out.len() {
        return Err(damaged("packed data refers outside of its chunk"));
    }
    let from = out.len() - offset;
    if offset >= len {
        out.extend_from_within(from..from + len);
    } else {
        for i in from..from + len {
            out.push(out[i]);
        }
    }
    Ok(())
}

pub fn xpress(data: &[u8], size: usize) -> Result<Vec<u8>> {
    let table = super::bytes(data, 0, 256)?;
    let lengths: Vec<u8> = table.iter().flat_map(|b| [b & 15, b >> 4]).collect();
    let codes = Codes::new(&lengths)?;
    let mut bits = Bits::new(&data[256..]);
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        bits.check()?;
        let symbol = codes.read(&mut bits)?;
        if symbol < 256 {
            out.push(symbol as u8);
            continue;
        }
        let offset_bits = (symbol >> 4 & 15) as u32;
        bits.need(16);
        let offset = 1 << offset_bits | bits.take(offset_bits) as usize;
        let mut len = symbol & 15;
        if len == 15 {
            len = usize::from(bits.byte()?);
            if len == 255 {
                len = usize::from(bits.byte()?) | usize::from(bits.byte()?) << 8;
            } else {
                len += 15;
            }
        }
        repeat(&mut out, offset, len + 3, size)?;
    }
    Ok(out)
}

const LITERALS: usize = 256;
const LENGTHS: usize = 249;

/// First distance and number of extra bits of each distance slot.
fn slots() -> [(u32, u32); 50] {
    let mut slots = [(0, 0); 50];
    let mut base = 0;
    for (i, slot) in slots.iter_mut().enumerate() {
        let bits = (i as u32 / 2).saturating_sub(1).min(17);
        *slot = (base, bits);
        base += 1 << bits;
    }
    slots
}

/// Code lengths are stored as differences from those of the block before.
fn read_lengths(bits: &mut Bits, lengths: &mut [u8]) -> Result<()> {
    let mut pre = [0u8; 20];
    for len in &mut pre {
        *len = bits.take(4) as u8;
    }
    let codes = Codes::new(&pre)?;
    let mut at = 0;
    while at < lengths.len() {
        bits.check()?;
        let symbol = codes.read(bits)?;
        let changed = |old: u8, by: usize| ((usize::from(old) + 17 - by) % 17) as u8;
        let (count, value) = match symbol {
            0..=16 => (1, changed(lengths[at], symbol)),
            17 => (4 + bits.take(4) as usize, 0),
            18 => (20 + bits.take(5) as usize, 0),
            _ => {
                let count = 4 + bits.take(1) as usize;
                let symbol = codes.read(bits)?;
                if symbol > 16 {
                    return Err(damaged("a Huffman code is wrong"));
                }
                (count, changed(lengths[at], symbol))
            }
        };
        let end = lengths.len().min(at + count);
        lengths[at..end].fill(value);
        at = end;
    }
    Ok(())
}

/// LZX as WIM uses it, for a window of up to 2 MB.
pub fn lzx(data: &[u8], size: usize) -> Result<Vec<u8>> {
    let slots = slots();
    let window_bits = size.max(1 << 15).next_power_of_two().trailing_zeros();
    let slot_count = match window_bits {
        15..=19 => window_bits as usize * 2,
        20 => 42,
        _ => 50,
    };
    let mut main = vec![0u8; LITERALS + slot_count * 8];
    let mut long = [0u8; LENGTHS];
    let mut recent = [1usize; 3];
    let mut bits = Bits::new(data);
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        let kind = bits.take(3);
        let mut left = if bits.take(1) == 1 {
            1 << 15
        } else {
            let mut len = bits.take(16) as usize;
            if window_bits >= 16 {
                len = len << 8 | bits.take(8) as usize;
            }
            len
        };
        if left == 0 || left > size - out.len() {
            return Err(damaged("a block has a wrong length"));
        }
        if kind == 3 {
            // Stored; the next word starts anew, even right at a word boundary.
            bits.need(1);
            let head = super::bytes(data, bits.at, 12)?;
            for (i, offset) in recent.iter_mut().enumerate() {
                *offset = super::u32_at(head, i * 4)? as usize;
            }
            out.extend_from_slice(super::bytes(data, bits.at + 12, left)?);
            let at = bits.at + 12 + left + left % 2;
            bits = Bits { data, at, buffer: 0, count: 0 };
            continue;
        }
        let aligned = match kind {
            1 => None,
            2 => {
                let mut lengths = [0u8; 8];
                for len in &mut lengths {
                    *len = bits.take(3) as u8;
                }
                Some(Codes::new(&lengths)?)
            }
            _ => return Err(damaged("an unknown kind of block")),
        };
        read_lengths(&mut bits, &mut main[..LITERALS])?;
        read_lengths(&mut bits, &mut main[LITERALS..])?;
        read_lengths(&mut bits, &mut long)?;
        let main = Codes::new(&main)?;
        let long = Codes::new(&long)?;
        while left > 0 {
            bits.check()?;
            let symbol = main.read(&mut bits)?;
            if symbol < LITERALS {
                out.push(symbol as u8);
                left -= 1;
                continue;
            }
            let symbol = symbol - LITERALS;
            let mut len = symbol % 8;
            if len == 7 {
                len += long.read(&mut bits)?;
            }
            len += 2;
            let slot = symbol / 8;
            let offset = if slot < 3 {
                recent.swap(0, slot);
                recent[0]
            } else {
                let (base, extra) = slots[slot];
                let more = match &aligned {
                    Some(codes) if extra >= 3 => {
                        bits.take(extra - 3) << 3 | codes.read(&mut bits)? as u32
                    }
                    _ => bits.take(extra),
                };
                recent = [(base + more - 2) as usize, recent[0], recent[1]];
                recent[0]
            };
            if len > left {
                return Err(damaged("a match is longer than its block"));
            }
            repeat(&mut out, offset, len, size)?;
            left -= len;
        }
    }
    calls(&mut out);
    Ok(out)
}

/// The packer made the targets of x86 calls absolute, so that they repeat; undo that.
fn calls(data: &mut [u8]) {
    const RANGE: i32 = 12_000_000;
    let end = data.len().saturating_sub(10);
    let mut at = 0;
    while at < end {
        if data[at] != 0xE8 {
            at += 1;
            continue;
        }
        let target: &mut [u8; 4] = (&mut data[at + 1..at + 5]).try_into().unwrap();
        let absolute = i32::from_le_bytes(*target);
        let here = at as i32;
        if (-here..RANGE).contains(&absolute) {
            let relative = if absolute >= 0 { absolute - here } else { absolute + RANGE };
            *target = relative.to_le_bytes();
        }
        at += 5;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_data_is_an_error() {
        // The bytes are made up; neither decoder may panic or run forever.
        let mut state = 7u32;
        for round in 0..3000 {
            let data: Vec<u8> = (0..300 + round % 200)
                .map(|_| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (state >> 16) as u8 & if round % 2 == 0 { 0xFF } else { 0x77 }
                })
                .collect();
            let _ = xpress(&data, 32768);
            let _ = lzx(&data, 32768);
        }
        assert!(xpress(&[], 10).is_err());
        assert!(lzx(&[], 10).is_err());
    }
}
