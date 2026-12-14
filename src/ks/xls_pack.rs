//! BIFF8 output packing. Rewrite cell references before rebuilding the SST.
//! Workbook-level addresses are updated by the caller after packing.
use super::{put32, u16at, u32at, Record, Result, SharedString};

const MAX_DATA: usize = 8224;
const SST: u16 = 0xfc;
const CONTINUE: u16 = 0x3c;
const EXT_SST: u16 = 0xff;
const LABEL_SST: u16 = 0xfd;
const RK: u16 = 0x27e;
const MUL_RK: u16 = 0xbd;

struct Table {
    parts: Vec<Record>,
    // Offsets of bucket starts relative to the workbook and record header.
    buckets: Vec<u8>,
    start: usize,
}
impl Table {
    fn room(&mut self, n: usize) -> &mut Vec<u8> {
        let last = self.parts.last().unwrap();
        if last.data.len() + n > MAX_DATA {
            self.start += last.data.len() + 4;
            self.parts.push(Record {
                old: usize::MAX,
                at: 0,
                kind: CONTINUE,
                data: Vec::new(),
            });
        }
        &mut self.parts.last_mut().unwrap().data
    }

    fn emit(&mut self, s: &SharedString, bucket: bool) -> Result<()> {
        let rich = !s.rich.is_empty();
        let ext = !s.phonetic.is_empty();
        let wide = s.text.chars().any(|ch| ch as u32 > 255);
        let width = if wide {
            s.text.chars().next().unwrap().len_utf16() * 2
        } else {
            1
        };
        let count =
            u16::try_from(s.text.encode_utf16().count()).map_err(|_| "SST string too long")?;
        // Never split the header from the first character.
        let header = 3 + 2 * usize::from(rich) + 4 * usize::from(ext);
        let offset = self.room(header + width).len() + 4;
        if bucket {
            self.buckets
                .extend_from_slice(&((self.start + offset) as u32).to_le_bytes());
            self.buckets
                .extend_from_slice(&(offset as u16).to_le_bytes());
            self.buckets.extend_from_slice(&[0, 0]);
        }
        let bytes = self.room(header);
        bytes.extend_from_slice(&count.to_le_bytes());
        bytes.push(wide as u8 | ((rich as u8) << 3) | ((ext as u8) << 2));
        if rich {
            bytes.extend_from_slice(&((s.rich.len() / 4) as u16).to_le_bytes());
        }
        if ext {
            bytes.extend_from_slice(&(s.phonetic.len() as u32).to_le_bytes());
        }
        for ch in s.text.chars() {
            let bytes = self.room(if wide { ch.len_utf16() * 2 } else { 1 });
            // Only a continuation of character data starts with a width byte.
            if bytes.is_empty() {
                bytes.push(wide as u8);
            }
            if wide {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
            } else {
                bytes.push(ch as u8);
            }
        }
        for run in s.rich.chunks_exact(4) {
            self.room(4).extend_from_slice(run);
        }
        let mut rest = s.phonetic.as_slice();
        while !rest.is_empty() {
            let part = self.room(1);
            let take = rest.len().min(MAX_DATA - part.len());
            part.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
        }
        Ok(())
    }
}

pub(super) fn dictionary(records: &mut Vec<Record>, sst: &[SharedString]) -> Result<()> {
    let index = records
        .iter()
        .position(|r| r.kind == SST)
        .ok_or("missing SST")?;
    let end = index
        + 1
        + records[index + 1..]
            .iter()
            .take_while(|r| r.kind == CONTINUE)
            .count();
    let mut total = 0u32;
    let mut used = vec![false; sst.len()];
    for r in records.iter().filter(|r| r.kind == LABEL_SST) {
        let id = u32at(&r.data, 6)? as usize;
        *used.get_mut(id).ok_or("LabelSst outside table")? = true;
        total += 1;
    }
    let count = used.iter().filter(|x| **x).count();
    let stride = (count / 128 + 1).max(8);
    let mut data = total.to_le_bytes().to_vec();
    data.extend_from_slice(&(count as u32).to_le_bytes());
    let mut table = Table {
        start: records[..index].iter().map(|r| r.data.len() + 4).sum(),
        parts: vec![Record {
            old: records[index].old,
            at: 0,
            kind: SST,
            data,
        }],
        buckets: (stride as u16).to_le_bytes().to_vec(),
    };
    let mut remap = vec![0u32; sst.len()];
    let mut new_id = 0;
    for (old, value) in sst.iter().enumerate() {
        if used[old] {
            table.emit(value, new_id % stride == 0)?;
            remap[old] = new_id as u32;
            new_id += 1;
        }
    }
    for r in records.iter_mut().filter(|r| r.kind == LABEL_SST) {
        let id = u32at(&r.data, 6)? as usize;
        put32(&mut r.data, 6, remap[id])?;
    }
    if let Some(ext) = records[end..]
        .iter_mut()
        .take_while(|r| r.kind != 0xa)
        .find(|r| r.kind == EXT_SST)
    {
        ext.data = table.buckets;
    }
    records.splice(index..end, table.parts);
    Ok(())
}

// The first four bytes are row and starting column. Each subsequent six
// bytes hold the original formatting index and the exact RK bits.
fn span(r: &Record) -> Result<Option<(u16, u16, u16)>> {
    let n = match r.kind {
        RK if r.data.len() == 10 => 1,
        MUL_RK if r.data.len() >= 18 && (r.data.len() - 6) % 6 == 0 => (r.data.len() - 6) / 6,
        _ => return Ok(None),
    };
    let first = u16at(&r.data, 2)?;
    let Some(last) = first.checked_add(n as u16 - 1).filter(|v| *v < 256) else {
        return Ok(None);
    };
    if r.kind == MUL_RK && u16at(&r.data, r.data.len() - 2)? != last {
        return Ok(None);
    }
    Ok(Some((u16at(&r.data, 0)?, first, last)))
}

pub(super) fn numbers(records: &mut Vec<Record>) -> Result<()> {
    let mut out: Vec<Record> = Vec::with_capacity(records.len());
    let mut previous = None;
    for r in records.drain(..) {
        let current = span(&r)?;
        if let (Some((row, start, last)), Some((next_row, col, end))) = (previous, current) {
            if row == next_row && last + 1 == col {
                let head = out.last_mut().unwrap();
                if head.kind == MUL_RK {
                    head.data.truncate(head.data.len() - 2);
                }
                let len = r.data.len() - if r.kind == MUL_RK { 2 } else { 0 };
                head.data.extend_from_slice(&r.data[4..len]);
                head.data.extend_from_slice(&end.to_le_bytes());
                head.kind = MUL_RK;
                previous = Some((row, start, end));
                continue;
            }
        }
        previous = current;
        out.push(r);
    }
    *records = out;
    Ok(())
}
