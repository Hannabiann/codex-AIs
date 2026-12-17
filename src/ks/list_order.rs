//! KS List.Order. Direction belongs to a descriptor, not to a whole result.
//! The member set stays unique even when an attribute has several values.
use super::{Fault, ListIds, Number, RecordList, Runtime, Value, MAX_STREAM_ORDER};
use crate::db::{fields::Value as Field, sort_key::Key};
use crate::ks::sql::MAX_INDEX_CANDIDATES;
use std::collections::HashSet;

fn field(value: &Value) -> Result<u16, Fault> {
    match value {
        Value::Number(Number::Integer(n)) => Ok(*n as u16),
        _ => Err(Fault::api(7002, "")),
    }
}

pub(super) fn descriptors(value: &Value) -> Result<(Vec<u16>, Vec<bool>), Fault> {
    let Value::Array(array) = value else {
        return Ok((vec![field(value)?], vec![false]));
    };
    let array = array.borrow();
    let n = array
        .get("length")
        .ok_or_else(|| Fault::api(7002, ""))?
        .number()? as usize;
    if n > MAX_STREAM_ORDER {
        return Err(Fault::api(7002, ""));
    }
    let mut attrs = Vec::with_capacity(n);
    let mut directions = Vec::with_capacity(n);
    for i in 0..n {
        let item = array
            .get(&i.to_string())
            .ok_or_else(|| Fault::api(7002, ""))?;
        let (id, reverse) = match item {
            Value::Object(o) | Value::ReadOnlyObject(o) => {
                let o = o.borrow();
                let Some(Value::Bool(reverse)) = o.get("Reverse") else {
                    return Err(Fault::api(7002, ""));
                };
                (field(o.get("Attr").unwrap_or(&Value::Null))?, *reverse)
            }
            _ => (field(item)?, false),
        };
        attrs.push(id);
        directions.push(reverse);
    }
    Ok((attrs, directions))
}

impl ListIds {
    pub(super) fn descending(&self, index: usize) -> bool {
        self.directions.get(index).copied().unwrap_or(false)
    }
    pub(super) fn reapply(&self) {
        self.invalidate_order();
        self.order_pending.set(true);
    }
}

impl Runtime<'_> {
    /// Materialize a list once. A repeated sort value may give an OID multiple
    /// non-adjacent positions. Size and the serialized frame still count it once.
    pub(super) fn store_selection(
        &self,
        list: &RecordList,
        mut ids: Vec<u32>,
        ranked: bool,
    ) -> Result<(), Fault> {
        let attrs = list.order.as_deref().unwrap_or_default();
        if ranked
            || attrs.is_empty()
            || list.ids.link_attr.get().is_some()
            || list.area == 0
            || attrs.iter().any(|&a| a == 0 || a == u16::MAX)
        {
            *list.ids.borrow_mut() = Some(ids);
            return Ok(());
        }
        let mut ordered = Vec::with_capacity(ids.len());
        // Bound the total number of key visits, including recursive
        // tie groups in documents with several multi-valued fields.
        let mut remaining = MAX_INDEX_CANDIDATES.max(ids.len().saturating_mul(attrs.len()));
        self.sort_positions(list, &ids, 0, &mut ordered, &mut remaining)?;
        if ordered.len() == ids.len() {
            *list.ids.borrow_mut() = Some(ordered);
        } else {
            let mut seen = HashSet::with_capacity(ids.len());
            ids.clear();
            ids.extend(ordered.iter().copied().filter(|id| seen.insert(*id)));
            *list.ids.borrow_mut() = Some(ids);
            *list.ids.ordered_rows.borrow_mut() = Some(ordered);
        }
        Ok(())
    }

    fn sort_positions(
        &self,
        list: &RecordList,
        ids: &[u32],
        level: usize,
        out: &mut Vec<u32>,
        remaining: &mut usize,
    ) -> Result<(), Fault> {
        let order = list.order.as_deref().unwrap_or_default();
        let Some(&attr) = order.get(level) else {
            return Ok(());
        };
        let descending = list.ids.descending(level);
        let start_row = out.len();
        *remaining = remaining.checked_sub(ids.len()).ok_or("List sort limit")?;
        let mut keys = Vec::with_capacity(ids.len());
        for &id in ids {
            crate::execution::check()?;
            let record = self.read_document(id, list.scope)?;
            let start = keys.len();
            for f in record.fields.iter().filter(|f| f.id == attr) {
                let key = match &f.value {
                    // On a small group the stored link bytes form the key.
                    Field::Integer(n) if f.wire_type == 5 => {
                        Key::Link(if ids.len() < 50 { n.swap_bytes() } else { *n })
                    }
                    _ => Key::field(Some(&f.value), f.wire_type == 3, true),
                };
                if keys.len() >= MAX_INDEX_CANDIDATES {
                    return Err("List sort limit".into());
                }
                keys.push((key, id));
            }
            if start == keys.len() {
                keys.push((Key::Missing, id));
            }
        }
        keys.sort_unstable_by(|(a, ia), (b, ib)| a.compare(b, descending).then(ia.cmp(ib)));
        keys.dedup();
        // Each equal-key group is sorted independently by the next descriptor.
        // Iterating the groups avoids building a Cartesian product of fields.
        for group in keys.chunk_by(|a, b| a.0 == b.0) {
            if level + 1 < order.len() && group.len() > 1 {
                let tied: Vec<_> = group.iter().map(|(_, id)| *id).collect();
                self.sort_positions(list, &tied, level + 1, out, remaining)?;
            } else {
                for &(_, id) in group {
                    // A nested sorter eliminates adjacent repeats within
                    // its own group only, never across parent groups.
                    if level + 1 < order.len() || out.len() == start_row || out.last() != Some(&id)
                    {
                        if out.len() >= MAX_INDEX_CANDIDATES {
                            return Err("List sort limit".into());
                        }
                        out.push(id);
                    }
                }
            }
        }
        Ok(())
    }
}
