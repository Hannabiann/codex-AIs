//! Delivery receipts for a scoped POP session. KS selects messages, groups
//! them and runs the importer. The host protects the boundary with the remote
//! mailbox: DELE requires a complete, unpacked group, QUIT requires the whole
//! group to be acknowledged. A failed session never commits half a group.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

struct Attachment {
    name: String,
    size: usize,
    checksum: [u8; 32],
    saved: bool,
}
struct Part {
    number: usize,
    slot: usize,
    files: Vec<Attachment>,
    acknowledged: bool,
}
struct Group {
    total: usize,
    parts: Vec<Part>,
    accepted: bool,
}
#[derive(Default)]
pub(super) struct Batch {
    groups: HashMap<String, Group>,
    by_slot: HashMap<usize, String>,
    stored: HashMap<String, usize>,
    bytes: usize,
}
fn invalid() -> Fault {
    Fault::api(668, "Incomplete or inconsistent exchange attachment set")
}

impl Batch {
    pub(super) fn track(&mut self, slot: usize, letter: &mut Letter) -> Result<()> {
        if !letter.text.contains(mail::MARKER) {
            return Ok(());
        }
        let mut fields = letter.subject.split('>');
        let name = fields
            .next()
            .filter(|s| !s.is_empty() && s.len() <= 200 && !s.chars().any(char::is_control))
            .ok_or_else(invalid)?;
        let part = fields
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(invalid)?;
        let count = fields
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(invalid)?;
        if fields.next().is_some()
            || count > 10000
            || part == 0
            || part > count
            || letter.incoming.is_empty()
        {
            return Err(invalid());
        }
        let mut files = Vec::with_capacity(letter.incoming.len());
        let mut new_bytes = self.bytes;
        for (file, data) in &letter.incoming {
            if !packet_name(file) || data.is_empty() {
                return Err(invalid());
            }
            new_bytes = new_bytes.saturating_add(data.len());
            if new_bytes > 2 * 1024 * 1024 * 1024usize {
                return Err(invalid());
            }
            files.push(Attachment {
                name: file.clone(),
                size: data.len(),
                checksum: <[u8; 32]>::from(Sha256::digest(data)),
                saved: false,
            });
        }
        let group = self.groups.entry(name.into()).or_insert_with(|| Group {
            total: count,
            parts: Vec::new(),
            accepted: false,
        });
        if group.total != count || group.accepted || self.by_slot.contains_key(&slot) {
            return Err(invalid());
        }
        // Keep conflicting parts in this group. Ignoring a duplicate could
        // turn an ambiguous set into an apparently complete packet.
        self.bytes = new_bytes;
        self.by_slot.insert(slot, name.into());
        letter.delivery = Some(slot);
        group.parts.push(Part {
            number: part,
            slot,
            files,
            acknowledged: false,
        });
        Ok(())
    }
    pub(super) fn store(
        &mut self,
        slot: usize,
        index: usize,
        path: &Path,
        data: &[u8],
    ) -> Result<()> {
        let group = self
            .by_slot
            .get(&slot)
            .and_then(|id| self.groups.get_mut(id))
            .ok_or_else(invalid)?;
        let record = group
            .parts
            .iter_mut()
            .find(|p| p.slot == slot)
            .and_then(|p| p.files.get_mut(index))
            .ok_or_else(invalid)?;
        if group.accepted
            || path.file_name().and_then(|s| s.to_str()) != Some(record.name.as_str())
            || record.size != data.len()
            || record.checksum != <[u8; 32]>::from(Sha256::digest(data))
        {
            return Err(invalid());
        }
        let name = record.name.to_ascii_lowercase();
        // More than one complete packet may use the same file name. Do not
        // reuse any file except one belonging to an already unpacked set.
        if let Some(&prev) = self.stored.get(&name) {
            if prev != slot && !self.groups[&self.by_slot[&prev]].accepted {
                return Err(invalid());
            }
        }
        crate::settings::atomic_write(path, data)
            .map_err(|_| Fault::api(668, "Cannot save exchange attachment"))?;
        self.stored.insert(name, slot);
        let group = self
            .by_slot
            .get(&slot)
            .and_then(|id| self.groups.get_mut(id))
            .ok_or_else(invalid)?;
        group
            .parts
            .iter_mut()
            .find(|p| p.slot == slot)
            .ok_or_else(invalid)?
            .files[index]
            .saved = true;
        Ok(())
    }
    pub(super) fn archive(&self, work: &Path, name: &str) -> Result<(String, String)> {
        let id = self
            .stored
            .get(&name.to_ascii_lowercase())
            .and_then(|s| self.by_slot.get(s))
            .ok_or_else(invalid)?;
        let group = &self.groups[id];
        let mut parts = HashSet::new();
        let mut files = HashSet::new();
        if group.accepted || group.total != group.parts.len() {
            return Err(invalid());
        }
        let mut first = None;
        for part in &group.parts {
            if !parts.insert(part.number) {
                return Err(invalid());
            }
            for f in &part.files {
                let key = f.name.to_ascii_lowercase();
                if !f.saved
                    || self.stored.get(&key) != Some(&part.slot)
                    || !files.insert(key.clone())
                {
                    return Err(invalid());
                }
                let path = work.join(&f.name);
                let m = path.symlink_metadata().map_err(|_| invalid())?;
                if !m.is_file()
                    || m.len() != f.size as u64
                    || path.canonicalize().ok().as_ref() != Some(&path)
                {
                    return Err(invalid());
                }
                if network::local_digest(&path)? != f.checksum {
                    return Err(invalid());
                }
                if key.ends_with(".7z.001") {
                    first = Some(f.name.clone());
                }
            }
        }
        let first = if files.len() == 1 && !name.to_ascii_lowercase().contains(".7z.") {
            name.to_owned()
        } else {
            let first = first.ok_or_else(invalid)?;
            let prefix = first[..first.len() - 3].to_ascii_lowercase();
            for i in 1..=files.len() {
                if !files.contains(&format!("{prefix}{i:03}")) {
                    return Err(invalid());
                }
            }
            first
        };
        Ok((id.clone(), first))
    }
    pub(super) fn accept(&mut self, id: String) {
        if let Some(group) = self.groups.get_mut(&id) {
            group.accepted = true;
        }
    }
    pub(super) fn acknowledge(&mut self, slot: usize) -> Result<()> {
        let group = self
            .by_slot
            .get(&slot)
            .and_then(|id| self.groups.get_mut(id))
            .filter(|g| g.accepted)
            .ok_or_else(invalid)?;
        group
            .parts
            .iter_mut()
            .find(|p| p.slot == slot)
            .ok_or_else(invalid)?
            .acknowledged = true;
        Ok(())
    }
    pub(super) fn check_commit(&self) -> Result<()> {
        for g in self.groups.values() {
            let n = g.parts.iter().filter(|p| p.acknowledged).count();
            if n != 0 && (n != g.total || !g.accepted) {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
