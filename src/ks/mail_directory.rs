//! POP message numbers are one-based, but KS indexes complete logical
//! letters. Keep the original order of the first appearance of each group.
use super::{mail, message, wire, Letter, Result};
use mailparse::MailHeaderMap;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Eq, Hash, PartialEq)]
enum Id {
    Single(String),
    Partial(String, String), // Sender and MIME id, not the individual Message-ID
    Slot(usize),
}

struct Piece {
    id: Id,
    number: usize,
    total: Option<usize>,
}

fn descriptor(bytes: &[u8], index: usize) -> Result<(Piece, usize)> {
    let (fields, offset) = mailparse::parse_headers(bytes).map_err(|_| super::mismatch())?;
    let field = |name| fields.get_first_value(name).unwrap_or_default();
    let content = mailparse::parse_content_type(&field("Content-Type"));
    let piece = if content.mimetype.eq_ignore_ascii_case("message/partial") {
        let number = |name| {
            content
                .params
                .get(name)
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|i| (1..=100_000).contains(i))
        };
        let id = content.params.get("id").filter(|s| !s.is_empty());
        let total = number("total");
        let valid = id.is_some() && (total.is_some() || !content.params.contains_key("total"));
        Piece {
            id: Id::Partial(field("From"), id.cloned().unwrap_or_default()),
            number: if valid {
                number("number").unwrap_or(0)
            } else {
                0
            },
            total,
        }
    } else {
        let id = field("Message-ID");
        Piece {
            id: if id.is_empty() {
                Id::Slot(index)
            } else {
                Id::Single(id)
            },
            number: 1,
            total: Some(1),
        }
    };
    Ok((piece, offset))
}

#[derive(Default)]
pub(super) struct Directory {
    groups: Vec<Group>,
    by_id: HashMap<Id, usize>,
}
#[derive(Default)]
struct Group {
    parts: Vec<(usize, usize)>,
    total: Option<usize>,
    invalid: bool,
}
pub(super) struct Entry {
    id: Id,
    pub(super) parts: Vec<usize>,
}

impl Directory {
    pub(super) fn add(&mut self, index: usize, headers: Option<&[u8]>) -> Result<()> {
        let piece = match headers {
            None => Piece {
                id: Id::Slot(index),
                number: 1,
                total: Some(1),
            },
            Some(bytes) => descriptor(bytes, index)?.0,
        };
        if matches!(&piece.id, Id::Single(id) if id.len()>998)
            || matches!(&piece.id, Id::Partial(sender,id) if sender.len()>998 || id.len()>998)
        {
            return Err(message::too_long());
        }
        let slot = self.by_id.entry(piece.id).or_insert_with(|| {
            self.groups.push(Group::default());
            self.groups.len() - 1
        });
        let group = &mut self.groups[*slot];
        group.invalid |= piece.number == 0;
        if let Some(total) = piece.total {
            group.invalid |= group.total.is_some_and(|prev| prev != total);
            group.total = Some(total);
        }
        group.parts.push((piece.number, index));
        Ok(())
    }
    pub(super) fn complete(self, previous: &[Entry]) -> Vec<Entry> {
        // Statistic scans into the active directory. A repeated id makes the
        // sequence ambiguous on this pass. Only complete entries survive.
        let active = previous.iter().map(|e| &e.id).collect::<HashSet<_>>();
        let mut entries = Vec::new();
        for (id, idx) in self.by_id {
            let group = &self.groups[idx];
            if group.invalid
                || group.total != Some(group.parts.len())
                || !matches!(&id, Id::Slot(_)) && active.contains(&id)
            {
                continue;
            }
            let mut parts = vec![0; group.parts.len()];
            for &(n, i) in &group.parts {
                if let Some(slot) = parts.get_mut(n - 1) {
                    *slot = i;
                }
            }
            if !parts.contains(&0) {
                entries.push((idx, Entry { id, parts }));
            }
        }
        entries.sort_unstable_by_key(|(i, _)| *i);
        entries.into_iter().map(|(_, e)| e).collect()
    }
}

impl Entry {
    pub(super) fn read(&self, pop: &mut mail::Pop) -> Result<Letter> {
        let mut data = Vec::new();
        for (n, &slot) in self.parts.iter().enumerate() {
            crate::execution::check()?;
            let mut packet = pop.receive_bounded(slot, wire::MAX_FILE - data.len())?;
            let (piece, offset) = descriptor(&packet, slot)?;
            if matches!(self.id, Id::Slot(_)) {
                // A server without TOP has no reliable part directory.
                if matches!(piece.id, Id::Partial(..)) {
                    return Err(super::mismatch());
                }
            } else if piece.id != self.id
                || piece.number != n + 1
                || piece.total.is_some_and(|count| count != self.parts.len())
            {
                return Err(super::mismatch());
            }
            if !matches!(self.id, Id::Partial(..)) {
                return Letter::receive(&mut packet);
            }
            // The POP transport terminates every fragment with a CRLF. KS
            // resumes writing at that position for the next part, including
            // when the split was inside a header or a line of plain text.
            let body = &packet[offset..];
            let part = if n + 1 == self.parts.len() {
                body
            } else {
                body.strip_suffix(b"\r\n").unwrap_or(body)
            };
            message::push(&mut data, part)?;
        }
        Letter::receive(&mut data)
    }
}
