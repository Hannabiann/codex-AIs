//! The mode-4 framing used for KS text streams. Reference distances count
//! from the current output position. No reference crosses a block boundary.
use super::crc16;

struct Bits {
    bytes: Vec<u8>,
    pending: u32,
    count: u32,
}
impl Bits {
    fn emit(&mut self, bits: u32, count: u32) {
        debug_assert!(bits < 1u32 << count && count <= 16);
        self.pending |= bits << self.count;
        self.count += count;
        while self.count >= 8 {
            self.bytes.push(self.pending as u8);
            self.pending >>= 8;
            self.count -= 8;
        }
    }

    fn gamma(&mut self, n: u32) {
        let width = (n + 1).ilog2();
        self.emit(1 << (width - 1), width);
        self.emit(n + 1 - (1 << width), width);
    }
}

fn pack(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 8 {
        return None;
    }
    // A two-byte prefix index uses offsets within this 65,000-byte frame.
    // Bound the chain length for incompressible inputs and repeated runs.
    let buckets = bytes.len().next_power_of_two().clamp(32, 8192);
    let mut heads = vec![u16::MAX; buckets];
    let mut previous = vec![u16::MAX; bytes.len()];
    let bucket =
        |i: usize| (usize::from(bytes[i]) * 257 + usize::from(bytes[i + 1])) & (buckets - 1);
    let mut output = Bits {
        bytes: Vec::with_capacity(bytes.len()),
        pending: 4,
        count: 3,
    };
    let mut i = 0;
    while i < bytes.len() {
        let mut best = 1;
        let mut distance = 0;
        // The final two bytes are literals. The reference may end exactly at
        // its starting point, but it must not overlap the bytes being copied.
        let max_len = bytes.len().saturating_sub(i + 2).min(257);
        if max_len >= 2 {
            let mut at = heads[bucket(i)];
            for _ in 0..96 {
                if at == u16::MAX {
                    break;
                }
                let p = at as usize;
                at = previous[p];
                let offset = i - p;
                let limit = max_len.min(offset);
                if limit <= best || bytes[p + best] != bytes[i + best] {
                    continue;
                }
                let mut n = 0;
                while n < limit && bytes[i + n] == bytes[p + n] {
                    n += 1;
                }
                if n <= best
                    || (n == 2
                        && (offset > 255 || (bytes[i - 1] == bytes[i] && bytes[i] == bytes[i + 1])))
                {
                    continue;
                }
                best = n;
                distance = offset as u32;
                if n == max_len {
                    break;
                }
            }
        }
        if best == 1 {
            output.emit(u32::from(bytes[i]) << 1, 9);
        } else {
            output.emit(if best == 2 { 3 } else { 1 }, 2);
            if best > 2 {
                output.gamma(best as u32 - 2);
                let high = distance >> 8;
                output.emit(u32::from(high == 0), 1);
                if high != 0 {
                    output.gamma(high);
                }
            }
            output.emit(distance & 255, 8);
        }
        if output.bytes.len() + 2 >= bytes.len() {
            return None;
        }
        let end = (i + best).min(bytes.len() - 1);
        for (p, previous_pos) in previous[..end].iter_mut().enumerate().skip(i) {
            let b = bucket(p);
            *previous_pos = heads[b];
            heads[b] = p as u16;
        }
        i += best;
    }
    output.emit(1, 2);
    output.gamma(256); // Reserved reference length 258 terminates a block.
    if output.count != 0 {
        output.bytes.push(output.pending as u8);
    }
    (output.bytes.len() < bytes.len()).then_some(output.bytes)
}

pub(super) fn frames(out: &mut Vec<u8>, bytes: &[u8], compress: bool) {
    for chunk in bytes.chunks(65000) {
        let packed = if compress { pack(chunk) } else { None };
        let stored = packed.as_deref().unwrap_or(chunk);
        out.extend((chunk.len() as u16).to_le_bytes());
        out.extend((stored.len() as u16).to_le_bytes());
        out.extend(crc16(stored).to_le_bytes());
        out.extend_from_slice(stored);
    }
}
