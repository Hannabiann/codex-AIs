//! Byte-oriented plain text returned by the SQL stream getters.
//! A document paragraph has a display format and can span several lines.
//! Byte offsets and character widths refer to the single-byte source encoding.
use crate::{
    db::fields::Field,
    rich_text::{self, Item, Row},
};

const LINE: usize = 68;
const MAX_SIZE: usize = 64 * 1024 * 1024;

pub(super) fn render(field: &Field) -> Result<Vec<u8>, String> {
    let data = crate::document::bytes(field)?;
    let mut out = Output(Vec::new());
    out.items(&rich_text::field_items(field)?, data, LINE)?;
    Ok(out.0)
}

struct Output(Vec<u8>);

impl Output {
    fn room(&self, n: usize) -> Result<(), String> {
        if n > MAX_SIZE.saturating_sub(self.0.len()) {
            return Err("SQL text stream too large".into());
        }
        Ok(())
    }

    fn spaces(&mut self, n: usize) {
        self.0.resize(self.0.len() + n, b' ');
    }

    fn items(&mut self, items: &[Item], data: &[u8], width: usize) -> Result<(), String> {
        for item in items {
            crate::execution::check()?;
            match item {
                Item::Inline { text, .. } => self.items(std::slice::from_ref(text), data, width)?,
                Item::Text {
                    start,
                    length,
                    format,
                    ..
                } => {
                    let input = data
                        .get(*start..start + length)
                        .ok_or("SQL text outside field")?;
                    let mut line = Vec::new();
                    for (i, raw) in input.split(|&b| b == b'\n').enumerate() {
                        if i & 255 == 0 {
                            crate::execution::check()?;
                        }
                        line.clear();
                        line.extend(raw.iter().filter_map(|&b| match b {
                            0 | 1 | 4 | 5 => None,
                            13 => Some(b' '),
                            14 => Some(b'\t'),
                            _ => Some(b),
                        }));
                        self.paragraph(&line, width, *format)?;
                    }
                }
                Item::Table {
                    rows,
                    children,
                    format,
                } => self.table(rows, children, data, width, *format)?,
                Item::Picture { .. } | Item::ObjectList { .. } => {}
            }
        }
        Ok(())
    }

    fn paragraph(&mut self, line: &[u8], width: usize, format: u16) -> Result<(), String> {
        let alignment = format & 3;
        if format & 0x8000 != 0 {
            self.room(width.max(line.len()) + 2)?;
            self.spaces(indent(alignment, width.saturating_sub(line.len())));
            self.0.extend_from_slice(line);
            self.0.extend_from_slice(b"\r\n");
            return Ok(());
        }
        let prefix = line.iter().take_while(|&&b| b == b' ').count();
        self.room(prefix + 2)?;
        self.spaces(prefix);
        let mut words = line[prefix..]
            .split(|&b| b == b' ' || b == b'\t')
            .filter(|w| !w.is_empty())
            .peekable();
        let mut first = true;
        let mut keep_first_gap = true;
        let mut group = Vec::new();
        while let Some(word) = words.next() {
            let available = if first {
                width.saturating_sub(prefix)
            } else {
                width
            };
            group.clear();
            group.push(word);
            let mut used = word.len();
            while let Some(&next) = words.peek() {
                if used + 1 + next.len() > available {
                    break;
                }
                used += 1 + next.len();
                group.push(next);
                words.next();
            }
            self.room(used.max(available) + 2)?;
            let extra = available.saturating_sub(used);
            self.spaces(indent(alignment, extra));
            // The first expanded line keeps its first word gap. An exact
            // fit leaves this pending for the following line.
            let fixed = usize::from(keep_first_gap);
            if extra != 0 || group.len() < 3 {
                keep_first_gap = false;
            }
            let gaps = if alignment == 3 && words.peek().is_some() {
                group.len().saturating_sub(1 + fixed)
            } else {
                0
            };
            let mut remainder = if gaps == 0 { 0 } else { (extra % gaps) / 2 };
            for (i, word) in group.iter().enumerate() {
                if i > 0 {
                    self.0.push(b' ');
                    if i > fixed && gaps != 0 {
                        remainder += extra;
                        self.spaces(remainder / gaps);
                        remainder %= gaps;
                    }
                }
                self.0.extend_from_slice(word);
            }
            self.0.extend_from_slice(b"\r\n");
            first = false;
        }
        if first {
            self.0.extend_from_slice(b"\r\n");
        }
        Ok(())
    }

    fn table(
        &mut self,
        rows: &[Row],
        children: &[Item],
        data: &[u8],
        width: usize,
        format: i32,
    ) -> Result<(), String> {
        let mut pos = 0;
        let mut border = Vec::new();
        for row in rows {
            if row.cells.is_empty() {
                continue;
            }
            let padding = columns(row.padding);
            let widths: Vec<_> = row.cells.iter().map(|c| columns(c.width).max(1)).collect();
            let occupied = widths.iter().sum::<usize>() + 1;
            let margin = columns(row.margin.max(0) as u16)
                + indent(format as u16 & 3, width.saturating_sub(occupied));
            let n = margin + occupied;
            self.room(n + 2)?;
            border.resize(border.len().max(n), 0);
            edge(&mut border, margin, row, &widths, true);
            self.room(border.len() + 2)?;
            self.0.extend_from_slice(&border);
            self.0.extend_from_slice(b"\r\n");
            border.fill(0);
            edge(&mut border, margin, row, &widths, false);

            let mut columns = Vec::new();
            let mut left = MAX_SIZE - self.0.len();
            for (cell, &w) in row.cells.iter().zip(&widths) {
                let parts = children
                    .get(pos..pos + cell.count)
                    .ok_or("SQL table child range")?;
                pos += cell.count;
                let mut content = Output(Vec::new());
                content.items(parts, data, w.saturating_sub(1 + 2 * padding).max(1))?;
                left = left
                    .checked_sub(content.0.len())
                    .ok_or("SQL table row too large")?;
                columns.push(content.0);
            }
            let mut lines: Vec<_> = columns
                .iter()
                .map(|c| c.split_inclusive(|&v| v == b'\n'))
                .collect();
            loop {
                self.room(n + 2)?;
                let start = self.0.len();
                self.spaces(margin);
                let mut any = false;
                let mut vertical = false;
                for ((cell, &w), col) in row.cells.iter().zip(&widths).zip(&mut lines) {
                    self.0.push(if vertical || cell.borders & 2 != 0 {
                        0x8c
                    } else {
                        b' '
                    });
                    vertical = cell.borders & 8 != 0;
                    let rest = w - 1;
                    let pad = padding.min(rest);
                    self.spaces(pad);
                    let mut body = &[][..];
                    if let Some(text) = col.next() {
                        any = true;
                        body = text.strip_suffix(b"\r\n").unwrap_or(text);
                    }
                    let len = body.len().min(rest - pad);
                    self.0.extend_from_slice(&body[..len]);
                    self.spaces(rest - pad - len);
                }
                if !any {
                    self.0.truncate(start);
                    break;
                }
                self.0.push(if vertical { 0x8c } else { b' ' });
                self.0.extend_from_slice(b"\r\n");
            }
        }
        if !border.is_empty() {
            self.room(border.len() + 2)?;
            self.0.extend_from_slice(&border);
            self.0.extend_from_slice(b"\r\n");
        }
        Ok(())
    }
}

fn indent(alignment: u16, extra: usize) -> usize {
    match alignment {
        1 => extra,
        2 => extra / 2,
        _ => 0,
    }
}

// Column widths are in eighths, with an exact half rounded down.
fn columns(units: u16) -> usize {
    (usize::from(units) + 3) / 8
}

// The high bit marks a rule. Low bits connect left, right, up and down.
// A separator shares the bottom edge of one row and the top of the next.
fn edge(buf: &mut [u8], mut at: usize, row: &Row, widths: &[usize], top: bool) {
    let vertical = if top { 0x88 } else { 0x84 };
    for (c, &w) in row.cells.iter().zip(widths) {
        if c.borders & 2 != 0 {
            buf[at] |= vertical;
        }
        if c.borders & 8 != 0 {
            buf[at + w] |= vertical;
        }
        if c.borders & (if top { 1 } else { 4 }) != 0 {
            buf[at] |= 0x82;
            buf[at + w] |= 0x81;
            for b in &mut buf[at + 1..at + w] {
                *b |= 0x83;
            }
        }
        at += w;
    }
    if top {
        for b in &mut buf[..=at] {
            if *b == 0 {
                *b = b' ';
            }
        }
    }
}
