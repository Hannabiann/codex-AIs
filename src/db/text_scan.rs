//! Some archives have a complete area index but no word index. Walk only
//! MainKey entries for the selected area, not arbitrary bytes in the file.
use super::{u16at, u32at, Entry, MainKey};
use crate::db::fields::{self, Record};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc::{sync_channel, TrySendError},
    Arc,
};

// Keep I/O ordered on one thread. Decoders only see bounded, owned windows.
// Do not fill the shared record cache with a one-off sequential read.
const WINDOW: u64 = 2 * 1024 * 1024;
const MAX_GAP: u64 = 64 * 1024;

struct Hint {
    area: u16,
    prefix: Vec<u8>,
    ids: Arc<[u32]>,
}

// Each hint is a superset for one prefix, from an unrestricted, completed
// traversal of a single area. A lookup can never stand in for the final
// visible-record check. Keep at most 512 KiB of OIDs per unindexed snapshot.
#[derive(Default)]
pub(in crate::db) struct Hints(std::sync::Mutex<std::collections::VecDeque<Hint>>);
impl std::fmt::Debug for Hints {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hints")
    }
}
const HINT_LIMIT: usize = 16_384;

struct Batch {
    bytes: Vec<u8>,
    records: Vec<(u32, std::ops::Range<usize>)>,
}
impl Batch {
    fn filter(
        self,
        accept: &impl Fn(u32, &Record) -> bool,
        hits: &mut Vec<u32>,
        limit: usize,
    ) -> Result<(), String> {
        for (oid, range) in self.records {
            crate::execution::check()?;
            let r =
                fields::parse_record(&self.bytes[range]).map_err(|e| format!("OID {oid}: {e}"))?;
            if r.integer(1024) != Some(oid) {
                return Err("record OID changed".into());
            }
            if accept(oid, &r) {
                push(hits, oid, limit)?;
            }
        }
        Ok(())
    }
}
fn push(hits: &mut Vec<u32>, oid: u32, limit: usize) -> Result<(), String> {
    if hits.len() >= limit {
        return Err(format!(
            "context candidate limit ({limit}); narrow the search"
        ));
    }
    hits.push(oid);
    Ok(())
}

// The KS pool can run several searches at once. Limit extra CPU workers
// across all scans and always allow synchronous progress on the KS thread.
static DECODERS: AtomicUsize = AtomicUsize::new(0);
struct Permit;
impl Permit {
    fn reserve(limit: usize) -> Option<Self> {
        if DECODERS.fetch_add(1, Ordering::Relaxed) < limit {
            Some(Self)
        } else {
            DECODERS.fetch_sub(1, Ordering::Relaxed);
            None
        }
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        DECODERS.fetch_sub(1, Ordering::Relaxed);
    }
}

impl MainKey {
    pub(in crate::db) fn text_hint(&self, area: u16, prefix: &[u8]) -> Option<Arc<[u32]>> {
        let hints = self.snapshot.text_hints.0.lock().ok()?;
        // A shorter, previously searched prefix gives a safe superset of
        // the longer one. The converse would silently lose documents.
        hints
            .iter()
            .filter(|h| h.area == area && prefix.starts_with(&h.prefix))
            .min_by_key(|h| h.ids.len())
            .map(|h| Arc::clone(&h.ids))
    }

    pub(in crate::db) fn remember_text_hint(&self, area: u16, prefix: Vec<u8>, ids: Vec<u32>) {
        if ids.len() > HINT_LIMIT || prefix.is_empty() {
            return;
        }
        if let Ok(mut hints) = self.snapshot.text_hints.0.lock() {
            hints.retain(|h| h.area != area || h.prefix != prefix);
            while hints.len() >= 8 {
                hints.pop_front();
            }
            hints.push_back(Hint {
                area,
                prefix,
                ids: ids.into(),
            });
        }
    }

    pub(in crate::db) fn scan_with_hint(
        &mut self,
        area: u16,
        oids: &[u32],
        limit: usize,
        prefix: Option<Vec<u8>>,
        possible: impl Fn(&Record) -> bool + Sync,
        accept: impl Fn(&Record) -> bool + Sync,
    ) -> Result<Vec<u32>, String> {
        let hint = std::sync::Mutex::new(Vec::new());
        let mut sparse = std::sync::atomic::AtomicBool::new(prefix.is_some());
        let matches = self.scan_text(oids, limit, |_oid, r| {
            if r.area != area || !possible(r) {
                return false;
            }
            if sparse.load(Ordering::Relaxed) {
                if let Ok(mut v) = hint.lock() {
                    if v.len() < HINT_LIMIT {
                        v.push(_oid);
                    } else {
                        sparse.store(false, Ordering::Relaxed);
                    }
                }
            }
            accept(r)
        })?;
        if *sparse.get_mut() {
            if let (Some(key), Ok(ids)) = (prefix, hint.into_inner()) {
                self.remember_text_hint(area, key, ids);
            }
        }
        Ok(matches)
    }

    /// Retain the same generation (including private report/cascade images),
    /// without holding the shared mounted-reader mutex during decompression.
    pub(in crate::db) fn scan_reader(&self) -> Result<Self, String> {
        let file = self
            .file
            .as_ref()
            .map(std::fs::File::try_clone)
            .transpose()
            .map_err(|e| e.to_string())?;
        Self::initialize(file, self.size, self.snapshot.clone())
    }

    pub(in crate::db) fn scan_text(
        &mut self,
        oids: &[u32],
        limit: usize,
        accept: impl Fn(u32, &Record) -> bool + Sync,
    ) -> Result<Vec<u32>, String> {
        let mut entries = self.lookup_many(oids)?;
        entries.retain(|e| e.block != u32::MAX);
        entries.sort_unstable_by_key(|e| e.block);
        crate::execution::check()?;
        let workers = if entries.len() < 4096 {
            0
        } else {
            std::thread::available_parallelism().map_or(0, |n| (n.get() - 1).min(3))
        };
        std::thread::scope(|scope| {
            let mut tasks = Vec::new();
            let mut senders = Vec::new();
            let filter = &accept;
            for _ in 0..workers {
                let Some(permit) = Permit::reserve(workers) else {
                    break;
                };
                let (send, receive) = sync_channel::<Batch>(0);
                let task = std::thread::Builder::new()
                    .name("db4-text".into())
                    .spawn_scoped(scope, move || -> Result<Vec<u32>, String> {
                        let _permit = permit;
                        let mut hits = Vec::new();
                        for batch in receive {
                            batch.filter(filter, &mut hits, limit)?;
                        }
                        Ok(hits)
                    });
                let Ok(task) = task else {
                    break;
                };
                tasks.push(task);
                senders.push(send);
            }
            let mut hits = Vec::new();
            let mut rest = &entries[..];
            'scan: while let Some(first) = rest.first() {
                crate::execution::check()?;
                let start = self.offset(first.block);
                let mut last = start;
                let mut n = 1;
                for e in &rest[1..] {
                    let at = self.offset(e.block);
                    if at - start >= WINDOW || at - last > MAX_GAP {
                        break;
                    }
                    last = at;
                    n += 1;
                }
                let (window, tail) = rest.split_at(n);
                rest = tail;
                let end = last.saturating_add(8192).min(self.size);
                let size = end.checked_sub(start).ok_or("text scan outside volume")?;
                let bytes = self.read(start, size as usize)?;
                let mut records = Vec::with_capacity(n);
                for &e in window {
                    let offset = (self.offset(e.block) - start) as usize;
                    if let Some(range) = self.inline_payload(e, &bytes, offset) {
                        records.push((e.oid, range));
                    } else {
                        // Crossing a window or an allocation map, or an invalid
                        // header: the normal reader handles framing and errors.
                        let record = self.record(e)?;
                        if filter(e.oid, &record) {
                            push(&mut hits, e.oid, limit)?;
                        }
                    }
                }
                if records.is_empty() {
                    continue;
                }
                let mut batch = Batch { bytes, records };
                for send in &senders {
                    match send.try_send(batch) {
                        Ok(()) => continue 'scan,
                        Err(TrySendError::Full(b)) => batch = b,
                        // The failed worker returns its original error below.
                        Err(TrySendError::Disconnected(_)) => break 'scan,
                    }
                }
                batch.filter(filter, &mut hits, limit)?;
            }
            drop(senders);
            for task in tasks {
                for oid in task.join().map_err(|_| "text scan worker failed")?? {
                    push(&mut hits, oid, limit)?;
                }
            }
            crate::execution::check()?;
            Ok(hits)
        })
    }

    fn inline_payload(&self, e: Entry, bytes: &[u8], at: usize) -> Option<std::ops::Range<usize>> {
        let h = bytes.get(at..at + 7)?;
        let n = u32at(h, 0) as usize;
        if h[4] != b'C'
            || u16at(h, 5) != e.checksum
            || !(6..=fields::MAX_FIELD).contains(&n)
            || u16at(&self.header, 5) > 0x611
                && n as u64 > self.map_units * self.unit * self.unit * 8
        {
            return None;
        }
        let start = at + 7;
        let end = start + n;
        (end <= bytes.len()).then_some(start..end)
    }
}
