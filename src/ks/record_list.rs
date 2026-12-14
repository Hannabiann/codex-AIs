//! Native List membership, backed by the same database query path as SQL.

use super::{Fault, Number, Rc, Runtime, Value};
use std::{
    cell::{Cell, Ref, RefCell, RefMut},
    collections::{HashMap, HashSet},
};

pub(super) fn method(key: &str) -> bool {
    matches!(key, "AddCondition" | "Condition" | "AddTemplate" | "Add" | "Find" | "AddEmptyCondition" | "Delete"
        | "IsInArray" | "CRC" | "NumDocByOrder" | "Index" | "Weight" | "isBullet"
        | "ToStream" | "FromStream" | "AddContext")
}

pub(super) fn is_condition(object: &super::Object) -> bool {
    matches!(object.borrow().get("\0typename"), Some(Value::String(s)) if s.borrow().as_str() == "Condition")
}

/// A Condition owns the filter's original target IDs. Each read of Links
/// returns an independent, editable List, never the filter's own storage.
pub(super) fn condition_member(object: &super::Object, key: &str) -> Value {
    let fields = object.borrow();
    match key {
        "Operation" | "1" => fields.get("Operation").cloned().unwrap_or(Value::Null),
        "Links" | "2" => {
            let Some(Value::List(saved)) = fields.get("Links") else { return Value::Null };
            let saved = saved.borrow();
            let ids = saved.ids.borrow().clone().unwrap_or_default();
            link_list(saved.scope, ids)
        }
        _ => Value::Null,
    }
}

fn link_list(scope: u32, ids: Vec<u32>) -> Value {
    Value::List(Rc::new(super::super::shared_cell::LocalCell::new(RecordList {
        scope, area: u16::MAX, order: None,
        conditions: vec![], condition_error: [0; 3],
        literal_substrings: vec![], query_all: false,
        ids: ListIds::new(Some(ids)),
    })))
}

/// KS distinguishes a document or integer OID from its printable string.
pub(super) fn oid(value: &Value) -> Result<u32, Fault> {
    if let Some((_, id)) = value.document_identity() {
        return Ok(id);
    }
    super::document_instance::oid(value)
}

pub(super) fn position(value: Option<&Value>) -> Result<Option<usize>, Fault> {
    match value {
        Some(Value::Number(Number::Integer(n))) => Ok(usize::try_from(*n).ok()),
        _ => Err(Fault::api(7002, "")),
    }
}

/// Ordered List contents with a lazy membership index. Append must not copy
/// and rehash the entire list for each document in a report loop.
#[derive(Debug)]
pub(super) struct ListIds {
    values: RefCell<Option<Vec<u32>>>,
    // Keep an ordinary list small. A weighted list must retain its own
    // scores, even if another query is executed by the same KS worker.
    ranks: RefCell<Option<Box<std::collections::BTreeMap<u32, u32>>>>,
    members: RefCell<Option<HashSet<u32>>>,
    // Built only for Index() on large lists. Membership checks in report
    // loops do not need to allocate an OID -> position table.
    positions: RefCell<Option<HashMap<u32, usize>>>,
    // Keep ordered (link target, document) entries separate from the
    // membership set. One document may occur at many positions.
    link_attr: Cell<Option<u16>>,
    links: RefCell<Option<Vec<u32>>>,
    pub reverse: Cell<bool>,
    pub order_pending: Cell<bool>,
}
impl ListIds {
    pub(super) fn new(values: Option<Vec<u32>>) -> Self {
        Self {
            values: RefCell::new(values),
            ranks: RefCell::new(None),
            members: RefCell::new(None),
            positions: RefCell::new(None),
            link_attr: Cell::new(None),
            links: RefCell::new(None),
            reverse: Cell::new(false),
            order_pending: Cell::new(false),
        }
    }
    pub(super) fn borrow(&self) -> Ref<'_, Option<Vec<u32>>> {
        self.values.borrow()
    }
    pub(super) fn borrow_mut(&self) -> RefMut<'_, Option<Vec<u32>>> {
        // Replacement, deletion, filtering and sorting all go through here.
        *self.members.borrow_mut() = None;
        self.invalidate_order();
        self.order_pending.set(false);
        self.values.borrow_mut()
    }
    fn invalidate_order(&self) {
        *self.positions.borrow_mut() = None;
        *self.links.borrow_mut() = None;
    }
    pub(super) fn contains(&self, id: u32) -> bool {
        let values = self.values.borrow();
        let Some(ids) = values.as_ref() else {
            return false;
        };
        if ids.len() < 128 {
            return ids.contains(&id);
        }
        self.members
            .borrow_mut()
            .get_or_insert_with(|| ids.iter().copied().collect())
            .contains(&id)
    }
    fn index(&self, oid: u32) -> Option<usize> {
        let borrowed = self.values.borrow();
        let members = borrowed.as_ref()?;
        let links = self.links.borrow();
        let ids = links.as_ref().unwrap_or(members);
        let offset = if ids.len() < 128 {
            ids.iter().position(|&id| id == oid)?
        } else {
            *self.positions.borrow_mut().get_or_insert_with(|| {
                let mut positions = HashMap::with_capacity(members.len());
                for (i, &id) in ids.iter().enumerate() {
                    positions.entry(id).or_insert(i);
                }
                positions
            }).get(&oid)?
        };
        Some(if links.is_none() && self.reverse.get() { ids.len() - 1 - offset } else { offset })
    }
    pub(super) fn append(&self, incoming: &[u32]) -> Result<bool, Fault> {
        let mut values = self.values.borrow_mut();
        let ids = values.get_or_insert_with(Vec::new);
        let mut members = self.members.borrow_mut();
        if members.is_none() && ids.len().saturating_add(incoming.len()) >= 128 {
            *members = Some(ids.iter().copied().collect());
        }
        let mut added = Vec::new();
        for &id in incoming {
            let unique = if let Some(seen) = members.as_mut() {
                seen.insert(id)
            } else {
                !ids.contains(&id) && !added.contains(&id)
            };
            if unique {
                added.push(id)
            }
        }
        if ids.len().saturating_add(added.len()) > crate::ks::sql::MAX_SQL_ROWS {
            // A failed append must not leave phantom members in the index.
            *members = None;
            return Err("List row limit".into());
        }
        let changed = !added.is_empty();
        if changed {
            self.invalidate_order();
            ids.extend(added);
            self.order_pending.set(true);
        }
        Ok(changed)
    }
}

/// The KS Condition object describes a field's filter, not the rows that
/// matched it. Keep the arguments rather than reparsing generated SQL.
#[derive(Debug, Clone)]
pub(super) struct ListCondition {
    attr: u16,
    operation: Option<u16>,
    detail: ConditionDetail,
    sql: String,
}

#[derive(Debug, Clone)]
enum ConditionDetail {
    Plain,
    Context,
    EmptyContext,
    FreeText(String),
    Links(Vec<u32>),
    DateStart(String),
    MissingBound,
}

#[derive(Debug)]
pub(super) struct RecordList {
    pub scope: u32,
    pub area: u16,
    pub order: Option<Vec<u16>>,
    pub conditions: Vec<ListCondition>,
    // Error, ErrorPos and ErrorSize are visible before materializing the list.
    pub condition_error: [u16; 3],
    // LIKE supplies candidates. Wildcards in literal substrings/prefixes
    // need a residual check on those candidates.
    pub literal_substrings: Vec<(u16, String, bool)>,
    pub query_all: bool,
    pub ids: ListIds,
}
fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
impl RecordList {
    // Only defer simple, validated predicates. Context errors, incomplete
    // ranges, manual membership and explicit sort keys stay eager.
    pub(super) fn deferred_filter(&self) -> bool {
        self.ids.borrow().is_none() && self.order.is_none()
            && self.condition_error == [0; 3] && self.literal_substrings.is_empty()
            && !self.conditions.is_empty()
            && self.conditions.iter().all(|c| matches!(c.detail,
                ConditionDetail::Plain | ConditionDetail::Links(_)))
    }

    pub(super) fn context(&self) -> Option<&str> {
        self.conditions.iter().rev().find_map(|c| match &c.detail {
            ConditionDetail::FreeText(text) => Some(text.as_str()),
            _ => None,
        })
    }

    pub(super) fn weighted(&self) -> bool {
        self.ids.ranks.borrow().is_some() && self.ids.borrow().is_some()
    }

    pub(super) fn add_context(&mut self, text: String, fuzzy: bool) -> Result<(), Fault> {
        if text.len() > 8192 { return Err("List context size limit".into()); }
        self.condition_error = [0; 3];
        let (detail, sql) = if fuzzy {
            // Hold the original string throughout lazy evaluation. The text
            // of a temporary KS argument may change after AddContext returns.
            let sql = match crate::db::free_text::terms(&text) {
                Ok(_) => format!("FREETEXT('{}')", text.replace('\'', "''")),
                Err(e) if e == "FREETEXT requires searchable words" => "OID=0".into(),
                Err(e) => return Err(e.into()),
            };
            (ConditionDetail::FreeText(text), sql)
        } else if text.is_empty() {
            (ConditionDetail::EmptyContext, "OID=0".into())
        } else {
            self.condition_error = if text.trim_matches(' ').is_empty() {
                [7, u16::MAX, u16::MAX]
            } else {
                crate::ks::sql::list_context_error(&text)?
            };
            if self.condition_error[0] != 0 { return Ok(()); }
            (ConditionDetail::Context, format!("CONTAINS(*,'{}')", text.replace('\'', "''")))
        };
        if fuzzy {
            self.conditions.retain(|c| !matches!(c.detail, ConditionDetail::FreeText(_)));
        }
        if self.conditions.len() >= 64 { return Err("List condition limit".into()); }
        self.conditions.push(ListCondition { attr: 0, operation: None, detail, sql });
        *self.ids.ranks.borrow_mut() = None;
        *self.ids.borrow_mut() = None;
        Ok(())
    }

    pub(super) fn add_template(
        &mut self,
        filters: Vec<ListCondition>,
        residuals: Vec<(u16, String, bool)>,
    ) -> Result<Value, Fault> {
        if self.conditions.len() + filters.len() > 64 {
            return Err("List condition limit".into());
        }
        // K5 intersects the pending attribute filters even for an explicit
        // false flag. This differs from the OR described in the old manual.
        // A template constrains the selection without registering its
        // conditions as local, individually inspectable field filters.
        self.conditions.extend(filters.into_iter().map(|mut c| { c.operation = None; c }));
        self.literal_substrings.extend(residuals);
        *self.ids.borrow_mut() = None;
        Ok(Value::Null)
    }

    pub(super) fn condition(&self, args: &[Value]) -> Result<Value, Fault> {
        let Some(Value::Number(Number::Integer(attr))) = args.first() else {
            return Err(Fault::api(7002, ""));
        };
        // Size, Find and enumeration materialize the result; K5 no longer
        // exposes the pending filter through Condition after that point.
        if self.ids.borrow().is_some() { return Ok(Value::Null); }
        let Ok(attr) = u16::try_from(*attr) else { return Ok(Value::Null); };
        let mut filters = self.conditions.iter().filter(|c| c.attr == attr && c.operation.is_some());
        let Some(first) = filters.next() else { return Ok(Value::Null); };
        let Some(operation) = first.operation else { return Ok(Value::Null); };
        let mut props = HashMap::from([
            ("\0typename".into(), Value::String("Condition".into())),
            ("Operation".into(), Value::numeric(operation as f64)),
        ]);
        if let ConditionDetail::Links(links) = &first.detail {
            let mut ids = links.clone();
            for other in filters {
                if let ConditionDetail::Links(more) = &other.detail { ids.extend_from_slice(more); }
            }
            ids.sort_unstable();
            ids.dedup();
            props.insert("Links".into(), link_list(self.scope, ids));
        }
        Ok(Value::ReadOnlyObject(Rc::new(RefCell::new(props))))
    }
}
// A List frame stores unique, ascending OIDs even when iteration walks a
// different order (including a link index with repeated document positions).
// The order descriptors can be reapplied in the receiving database scope.
const MAX_STREAM_ORDER: usize = 64;

impl RecordList {
    fn decode_frame(scope: u32, data: &[u8]) -> Result<(Self, usize), Fault> {
        let invalid = || Fault::api(7002, "");
        let count = u32::from_le_bytes(
            data.get(..4).ok_or_else(invalid)?.try_into().map_err(|_| invalid())?
        ) as usize;
        if count > crate::ks::sql::MAX_SQL_ROWS {
            return Err(invalid());
        }
        let end_ids = 4 + 4 * count;
        let orders = u16::from_le_bytes(
            data.get(end_ids..end_ids + 2).ok_or_else(invalid)?.try_into().map_err(|_| invalid())?
        ) as usize;
        if orders > MAX_STREAM_ORDER || orders * count > crate::ks::sql::MAX_INDEX_CANDIDATES {
            return Err(invalid());
        }
        let end_orders = end_ids + 2 + orders * 10;
        let length = end_orders + 5;
        // Check the whole frame before reserving memory or accessing metadata.
        let frame = data.get(..length).ok_or_else(invalid)?;
        let area = u16::from_le_bytes([frame[end_orders], frame[end_orders + 1]]);
        if frame[end_orders + 2..] != [0; 3] {
            return Err(invalid());
        }
        let mut order = Vec::with_capacity(orders);
        let mut reverse = false;
        for descriptor in frame[end_ids + 2..end_orders].chunks_exact(10) {
            let descending = descriptor[4] != 0;
            if u16::from_le_bytes([descriptor[0], descriptor[1]]) != area
                || descriptor[4] > 1 || descriptor[5..] != [0; 5]
                || (!order.is_empty() && reverse != descending)
            {
                return Err(invalid());
            }
            reverse = descending;
            order.push(u16::from_le_bytes([descriptor[2], descriptor[3]]));
        }
        let mut ids = Vec::with_capacity(count);
        for bytes in frame[4..end_ids].chunks_exact(4) {
            let oid = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if oid == 0 || ids.last().is_some_and(|&last| last >= oid) {
                return Err(invalid());
            }
            ids.push(oid);
        }
        let ids = ListIds::new(Some(ids));
        ids.reverse.set(reverse);
        ids.order_pending.set(!order.is_empty());
        Ok((Self {
            scope,
            area,
            order: (!order.is_empty()).then_some(order),
            conditions: Vec::new(),
            condition_error: [0; 3],
            literal_substrings: Vec::new(),
            query_all: false,
            ids,
        }, length))
    }
}

impl Runtime<'_> {
    pub(super) fn list_from_stream(&self, list: &mut RecordList, args: &[Value]) -> Result<Value, Fault> {
        let [Value::ReadStream(stream)] = args else { return Err(Fault::api(7002, "")); };
        let mut input = stream.borrow_mut();
        if input.closed {
            return Err("stream closed".into());
        }
        let bytes = input.data.get(input.position..).ok_or_else(|| Fault::api(7002, ""))?;
        let (restored, consumed) = RecordList::decode_frame(list.scope, bytes)?;
        let order = restored.order.as_deref().unwrap_or_default();
        // No DB handle is loaded from the frame. Check scope and area before
        // a sort can use any document fields. Mixed lists only support OIDs.
        let mixed = matches!(restored.area, 0 | u16::MAX);
        if mixed && order.iter().any(|a| !matches!(*a, 0 | u16::MAX)) {
            return Err(Fault::api(7002, ""));
        }
        {
            let members = restored.ids.borrow();
            let members = members.as_deref().unwrap_or_default();
            if !mixed || !members.is_empty() {
                self.synchronize_shared_database(list.scope)?;
                let invalid = || Fault::api(7002, "");
                let host = self.dbhost.as_ref().ok_or_else(invalid)?.borrow();
                if !mixed {
                    let schema = host.shared_schema(list.scope)?;
                    let area = schema.areas.get(&restored.area).ok_or_else(invalid)?;
                    if order.iter().any(|a| !matches!(*a, 0 | u16::MAX) && !area.fields.contains_key(a)) {
                        return Err(invalid());
                    }
                }
                // Absent, out-of-scope and wrong-area OIDs all produce the
                // same error. Never fall back to a lookup in another scope.
                for &oid in members {
                    crate::execution::check()?;
                    let meta = host.metadata(list.scope, oid).map_err(|_| invalid())?.ok_or_else(invalid)?;
                    if !mixed && meta.area != restored.area {
                        return Err(invalid());
                    }
                }
            }
        }
        restored.ids.link_attr.set(self.list_link_attr(&restored, order)?);
        *list = restored;
        input.position += consumed;
        input.copied_write_end = None;
        Ok(Value::Null)
    }

    pub(super) fn list_to_stream(&self, list: &RecordList, args: &[Value]) -> Result<Value, Fault> {
        let [Value::ReadStream(stream)] = args else { return Err(Fault::api(7002, "")); };
        let mut output = stream.borrow_mut();
        if output.closed || !output.virtual_text {
            return Err(Fault::api(7002, ""));
        }
        let order = list.order.as_deref().unwrap_or_default();
        let mut ids = self.list_ids(list)?;
        if ids.len() > crate::ks::sql::MAX_SQL_ROWS || order.len() > MAX_STREAM_ORDER
            || order.len() * ids.len() > crate::ks::sql::MAX_INDEX_CANDIDATES
        {
            return Err("List stream size limit".into());
        }
        ids.sort_unstable();
        let mut bytes = Vec::with_capacity(11 + ids.len() * 4 + order.len() * 10);
        bytes.extend_from_slice(&(ids.len() as u32).to_le_bytes());
        for id in ids {
            bytes.extend_from_slice(&id.to_le_bytes());
        }
        bytes.extend_from_slice(&(order.len() as u16).to_le_bytes());
        for attr in order {
            bytes.extend_from_slice(&list.area.to_le_bytes());
            bytes.extend_from_slice(&attr.to_le_bytes());
            bytes.push(u8::from(list.ids.reverse.get()));
            bytes.extend_from_slice(&[0; 5]);
        }
        bytes.extend_from_slice(&list.area.to_le_bytes());
        bytes.extend_from_slice(&[0; 3]);
        output.insert_text(&bytes)?;
        Ok(Value::Null)
    }

    fn prepare_list_order(&self, list: &RecordList) -> Result<(), Fault> {
        if list.ids.order_pending.get() || list.ids.borrow().is_none() {
            self.list_ids(list)?;
        }
        let Some(attr) = list.ids.link_attr.get() else { return Ok(()); };
        if list.ids.links.borrow().is_some() { return Ok(()); }
        let mut keys = Vec::new();
        let mut missing = Vec::new();
        let members = list.ids.borrow();
        let ids = members.as_deref().unwrap_or_default();
        // K5 switches from sorting the stored bytes to walking the numeric
        // link index at 50 members, regardless of the number of link values.
        let raw_keys = ids.len() < 50;
        for &id in ids {
            crate::execution::check()?;
            let record = self.read_document(id, list.scope)?;
            let start = keys.len();
            for f in record.fields.iter().filter(|f| f.id == attr && f.wire_type == 5) {
                if let crate::db::fields::Value::Integer(target) = f.value {
                    if keys.len() >= crate::ks::sql::MAX_INDEX_CANDIDATES {
                        return Err("List link order limit".into());
                    }
                    let key = if raw_keys { target.swap_bytes() } else { target };
                    keys.push((if list.ids.reverse.get() { !key } else { key }, id));
                }
            }
            if keys.len() == start { missing.push(id); }
        }
        keys.sort_unstable();
        // Adjacent occurrences collapse even when their link targets differ.
        let mut ordered: Vec<_> = keys.into_iter().map(|(_, id)| id).collect();
        ordered.dedup();
        missing.sort_unstable();
        ordered.extend(missing);
        *list.ids.links.borrow_mut() = Some(ordered);
        Ok(())
    }
    pub(super) fn list_index(&self, list: &RecordList, id: u32) -> Result<Value, Fault> {
        self.prepare_list_order(list)?;
        Ok(list.ids.index(id).map(|i| Value::numeric(i as f64)).unwrap_or(Value::Null))
    }
    pub(super) fn list_crc(&self, list: &RecordList, args: &[Value]) -> Result<Value, Fault> {
        // No sort key means no annotation. The primary name index uses the
        // CRC of the upper-case CP1251 key, including its terminating zero.
        let Some(order) = &list.order else { return Ok(Value::Null); };
        let zero = Value::numeric(0.0);
        if order.first() != Some(&1) { return Ok(zero); }
        let Some(index) = position(args.first())? else { return Ok(zero); };
        let Some(id) = self.list_item(list, index)? else { return Ok(zero); };
        let record = self.read_document(id, list.scope)?;
        let Some(field) = record.fields.iter().find(|f| f.id == 1) else { return Ok(zero); };
        let crate::db::fields::Value::String(raw) = &field.value else { return Ok(zero); };
        Ok(Value::numeric(crate::db::writer::annotation_crc(raw) as f64))
    }
    pub(super) fn list_len(&self, list: &RecordList) -> Result<usize, Fault> {
        if let Some(ids) = list.ids.borrow().as_ref() {
            return Ok(ids.len());
        }
        Ok(self.list_ids(list)?.len())
    }
    pub(super) fn list_weight(&self, list: &RecordList, args: &[Value]) -> Result<Value, Fault> {
        let index = if args.is_empty() { Some(0) } else { position(args.first())? };
        if let Some(i) = index.filter(|_| list.context().is_some()) {
            if let Some(oid) = self.list_item(list, i)? {
                let rank = list.ids.ranks.borrow().as_ref()
                    .and_then(|ranks| ranks.get(&oid)).copied().unwrap_or(0);
                return Ok(Value::integer(i64::from(rank)));
            }
        }
        Ok(Value::integer(0))
    }
    pub(super) fn list_item(&self, list: &RecordList, index: usize) -> Result<Option<u32>, Fault> {
        self.prepare_list_order(list)?;
        if let Some(ids) = list.ids.links.borrow().as_ref() {
            return Ok(ids.get(index).copied());
        }
        let ids = list.ids.borrow();
        let ids = ids.as_deref().unwrap_or_default();
        Ok(if list.ids.reverse.get() {
            ids.len().checked_sub(index.saturating_add(1)).and_then(|i| ids.get(i))
        } else { ids.get(index) }.copied())
    }
    pub(super) fn list_area(&self, value: &Value, scope: u32) -> Result<u16, Fault> {
        let area = match value {
            Value::String(name) if { let name = name.borrow(); !name.is_empty() && name.parse::<f64>().is_err() } => {
                let structure = self.member(self.database_for(scope)?, "Struct".into())?;
                let definition = self.member(structure, name.to_string())?;
                if matches!(definition, Value::Null) {
                    return Err(format!("List area absent: {name}").into());
                }
                self.member(definition, "Area".into())?.number()?
            }
            _ => value.number()?,
        };
        if !area.is_finite() || !(0.0..=65535.0).contains(&area) || area.fract() != 0.0 {
            return Err("List area invalid".into());
        }
        Ok(area as u16)
    }
    pub(super) fn list_set(
        &self,
        list: &mut RecordList,
        key: &str,
        value: Value,
    ) -> Result<(), Fault> {
        fn field(value: &Value) -> Result<u16, Fault> {
            let n = value.number()?;
            if !n.is_finite() || n < 0.0 || n > u16::MAX as f64 || n.fract() != 0.0 {
                return Err("Invalid List field or area number".into());
            }
            Ok(n as u16)
        }
        match key {
            "Context" => list.add_context(value.text(), true)?,
            "isReverse" => {
                let Value::Bool(_) = value else { return Err(Fault::api(7002,"")); };
                let Some(order) = &list.order else { return Ok(()); };
                if order.iter().all(|&a| a == 0 || a == u16::MAX) { return Ok(()); }
                // Both true and false toggle an existing sort. A new Order
                // always starts in the forward direction.
                // Reverse ties before reapplying the stable sort. Backwards
                // traversal then preserves equal-key order.
                if list.ids.link_attr.get().is_some() {
                    list.ids.invalidate_order();
                } else if order.iter().all(|&a| a != 0 && a != u16::MAX) {
                    let mut ids = self.list_ids(list)?;
                    ids.reverse();
                    for attr in order.iter().rev() {
                        ids = self.ordered_ids(ids, list.scope, *attr)?;
                    }
                    *list.ids.borrow_mut() = Some(ids);
                }
                list.ids.reverse.set(!list.ids.reverse.get());
            }
            "Area" => {
                // Unlike the constructor, the property takes only an integer.
                // Even setting the same area discards explicit membership.
                let Value::Number(Number::Integer(area)) = value else {
                    return Err(Fault::api(7002, ""));
                };
                list.area = u16::try_from(area).map_err(|_| Fault::api(7002, ""))?;
                list.query_all = true;
                list.ids.link_attr.set(self.list_link_attr(list, list.order.as_deref().unwrap_or_default())?);
                *list.ids.borrow_mut() = None;
            }
            "Size" => return Err(Fault::api(7010, "")),
            "Order" => {
                let fields = if let Value::Array(a) = &value {
                    let a = a.borrow();
                    let len = a.get("length").ok_or("Array length missing")?.number()? as usize;
                    (0..len)
                        .map(|i| field(a.get(&i.to_string()).unwrap_or(&Value::Null)))
                        .collect::<Result<Vec<_>, _>>()?
                } else {
                    vec![field(&value)?]
                };
                let link_attr = self.list_link_attr(list, &fields)?;
                if link_attr.is_none() {
                    // Stable sorts from last to first implement native multi-field ordering.
                    for &attr in fields.iter().rev() {
                        self.list_sort(list, attr)?;
                    }
                }
                list.ids.invalidate_order();
                list.ids.link_attr.set(link_attr);
                list.ids.reverse.set(false);
                list.order = Some(fields);
            }
            _ => return Err("Unsupported List property".into()),
        }
        Ok(())
    }
    fn list_link_attr(&self, list: &RecordList, order: &[u16]) -> Result<Option<u16>, Fault> {
        let [attr] = order else { return Ok(None); };
        if *attr <= 1 || list.area == 0 { return Ok(None); }
        let Some(host) = &self.dbhost else { return Ok(None); };
        let schema = host.borrow().shared_schema(list.scope)?;
        Ok(schema.areas.get(&list.area).and_then(|a| a.fields.get(attr))
            .filter(|f| f.kind == 5).map(|f| f.id))
    }
    pub(super) fn list_sort(&self, list: &mut RecordList, attr: u16) -> Result<(), Fault> {
        // Setting the order on a newly constructed list must not search the
        // entire area. Changing the order invalidates the sort; the list
        // materializes it on access. Add switches to explicit contents instead.
        if list.ids.borrow().is_none() && (list.conditions.is_empty()
            || list.conditions.iter().any(|c| matches!(c.detail, ConditionDetail::EmptyContext | ConditionDetail::FreeText(_)))) {
            return Ok(());
        }
        // A mixed-area native List has no attribute schema: Order retains OID order.
        let ids = if list.area == 0 {
            let mut ids = self.list_ids(list)?;
            ids.sort_unstable();
            ids
        } else {
            self.ordered_ids(self.list_ids(list)?, list.scope, attr)?
        };
        *list.ids.borrow_mut() = Some(ids);
        Ok(())
    }
    pub(super) fn ordered_ids(&self, ids: Vec<u32>, scope: u32, attr: u16) -> Result<Vec<u32>, Fault> {
        let mut keyed = Vec::new();
        for id in ids {
            let r = self.read_document(id, scope)?;
            let key = match r.fields.iter().find(|f| f.id == attr).map(|f| &f.value) {
                Some(crate::db::fields::Value::String(b)) => crate::db::decode(b).to_lowercase(),
                Some(crate::db::fields::Value::Integer(n)) => format!("{n:010}"),
                Some(crate::db::fields::Value::Date(b)) => format!(
                    "{:04}{:02}{:02}",
                    i16::from_le_bytes([b[0], b[1]]),
                    b[2],
                    b[3]
                ),
                Some(crate::db::fields::Value::Timestamp(b)) => format!(
                    "{:04}{:02}{:02}{:02}{:02}{:02}{:02}",
                    u16::from_be_bytes([b[0], b[1]]),
                    b[2],
                    b[3],
                    b[4],
                    b[5],
                    b[6],
                    b[7]
                ),
                None => String::new(),
                _ => return Err("List sort type not implemented".into()),
            };
            keyed.push((key, id));
        }
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(keyed.into_iter().map(|(_, id)| id).collect())
    }
    pub(super) fn list_empty_condition(
        &self,
        list: &mut RecordList,
        values: &[Value],
    ) -> Result<Value, Fault> {
        if values.len() != 1 {
            return Err("List.AddEmptyCondition expects an attribute".into());
        }
        let host = self
            .dbhost
            .as_ref()
            .ok_or("List requires database")?
            .borrow();
        let schema = host.schema(list.scope)?;
        let area = schema.areas.get(&list.area).ok_or("List area absent")?;
        let Value::Number(Number::Integer(attr)) = values[0] else {
            return Err(Fault::api(7002, ""));
        };
        let Some(field) = u16::try_from(attr).ok().and_then(|a| area.fields.get(&a)) else {
            return Ok(Value::Null);
        };
        if list.conditions.len() >= 64 {
            return Err("List condition limit".into());
        }
        list.conditions.push(ListCondition {
            attr: field.id, operation: None, detail: ConditionDetail::Plain,
            sql: format!("{} IS NULL", quoted(&field.name)),
        });
        *list.ids.borrow_mut() = None;
        Ok(Value::Null)
    }
    pub(super) fn list_ids(&self, list: &RecordList) -> Result<Vec<u32>, Fault> {
        let cached=list.ids.borrow().clone();
        if let Some(mut ids) = cached {
            if list.ids.order_pending.get() {
                if let Some(attrs)=list.order.as_ref().filter(|_| list.ids.link_attr.get().is_none()) {
                    if list.area!=0 && attrs.iter().all(|a| *a!=0 && *a!=u16::MAX) {
                        for &attr in attrs.iter().rev() { ids=self.ordered_ids(ids,list.scope,attr)?; }
                    } else { ids.sort_unstable(); }
                } else { ids.sort_unstable(); }
                *list.ids.borrow_mut()=Some(ids.clone());
            }
            return Ok(ids);
        }
        // An explicit area (including zero) is a lazy query. Add switches to
        // an explicit membership set before that query is materialized.
        if list.conditions.is_empty() && !list.query_all {
            return Ok(Vec::new());
        }
        let host = self
            .dbhost
            .as_ref()
            .ok_or("List requires a database")?
            .borrow();
        let schema = host.schema(list.scope)?;
        let Some(area) = schema.areas.get(&list.area) else {
            return Ok(Vec::new());
        };
        let mut sql = format!("SELECT OID FROM {}", quoted(&area.name));
        if matches!(list.conditions.as_slice(), [ListCondition { detail: ConditionDetail::EmptyContext, .. }]) {
            return Err(Fault::api(604, ""));
        }
        if !list.conditions.is_empty() {
            sql.push_str(" WHERE ");
            for (i, filter) in list.conditions.iter().enumerate() {
                if matches!(filter.detail, ConditionDetail::MissingBound) {
                    return Err(Fault::api(609, "Index out of range"));
                }
                if i != 0 { sql.push_str(" AND "); }
                sql.push_str(&filter.sql);
            }
        }
        let ranked = list.context().is_some();
        if ranked { sql.push_str(" ORDER BY FREETEXT_RANK"); }
        if std::env::var_os("KODEKS_TRACE_SQL").is_some_and(|v| v == "1") {
            eprintln!("KS List query: {sql}");
        }
        let mut ids = host.query(list.scope, &sql)?;
        if ranked {
            let scores = host.fulltext_result(list.scope, &sql)?.ranks;
            *list.ids.ranks.borrow_mut() = Some(Box::new(scores));
        }
        if !list.literal_substrings.is_empty() {
            let mut selected = Vec::new();
            for oid in ids {
                crate::execution::check()?;
                let Some(record) = host.read(list.scope, oid)? else { continue; };
                if list.literal_substrings.iter().all(|(field, needle, prefix)| record.fields.iter().any(|f| {
                    f.id == *field && matches!(f.wire_type, 2 | 3) && match &f.value {
                        crate::db::fields::Value::String(bytes) => {
                            let text = crate::db::decode(bytes).to_uppercase();
                            if *prefix { text.starts_with(needle) } else { text.contains(needle) }
                        }
                        _ => false,
                    }
                })) { selected.push(oid); }
            }
            ids = selected;
        }
        drop(host);
        let mut ids = ids;
        if let Some(attrs) = list.order.as_ref().filter(|_| !ranked && list.ids.link_attr.get().is_none()) {
            for &attr in attrs.iter().rev() {
                ids = self.ordered_ids(ids, list.scope, attr)?;
            }
        }
        *list.ids.borrow_mut() = Some(ids.clone());
        Ok(ids)
    }
    pub(super) fn list_condition(
        &self,
        list: &mut RecordList,
        values: &[Value],
        incoming: Option<&[u32]>,
    ) -> Result<Value, Fault> {
        if !(2..=3).contains(&values.len()) {
            return Err("List.AddCondition expects field, value[, mode]".into());
        }
        let mode = match values.get(2) {
            Some(Value::Number(Number::Integer(mode))) => *mode as u16,
            None => 0,
            _ => return Err(Fault::api(7002, "")),
        };
        if list.conditions.len() >= 64 {
            return Err("List condition limit".into());
        }
        let host = self
            .dbhost
            .as_ref()
            .ok_or("List requires a database")?
            .borrow();
        let schema = host.schema(list.scope)?;
        let Some(area) = schema.areas.get(&list.area) else {
            *list.ids.borrow_mut() = Some(Vec::new());
            return Ok(Value::Null);
        };
        let Value::Number(Number::Integer(attr)) = values[0] else {
            return Err(Fault::api(7002, ""));
        };
        let Some(field) = u16::try_from(attr).ok().and_then(|a| area.fields.get(&a)) else {
            // Unknown numeric fields are ignored in K5.
            return Ok(Value::Null);
        };
        if incoming.is_some() && field.kind != 5 {
            return Err(Fault::api(7002, ""));
        }
        let attr = field.id;
        list.condition_error = [0; 3];
        let column = quoted(&field.name);
        let mut operation = Some(mode);
        let mut detail = ConditionDetail::Plain;
        let sql = match field.kind {
            1 => {
                let Value::Date(d) = &values[1] else {
                    return Err(Fault::api(7002, ""));
                };
                let p = d.borrow().parts();
                let literal = format!("{{d '{:04}-{:02}-{:02}'}}", p[0], p[1] + 1, p[2]);
                // Range modes 3/4 leave one boundary pending. The next
                // condition on this field completes or replaces the bound.
                if let Some(prev) = list.conditions.iter_mut().find(|c|
                    c.attr == attr && c.operation.is_some() && matches!(c.detail, ConditionDetail::DateStart(_)))
                {
                    let ConditionDetail::DateStart(first) = &prev.detail else { unreachable!() };
                    let (op, predicate) = match (prev.operation, mode) {
                        (Some(3), 1) => (3, format!("({column} >= {first} AND {column} <= {literal})")),
                        (Some(4), 2) => (4, format!("({column} <= {first} OR {column} >= {literal})")),
                        (_, 1) => (1, format!("{column} <= {literal}")),
                        (_, 2) => (2, format!("{column} >= {literal}")),
                        (Some(3), 3) => (2, format!("{column} >= {first}")),
                        (Some(4), 4) => (1, format!("{column} <= {first}")),
                        _ => return Err(Fault::api(7002, "")),
                    };
                    prev.operation = Some(op);
                    prev.sql = predicate;
                    prev.detail = ConditionDetail::Plain;
                    *list.ids.borrow_mut() = None;
                    return Ok(Value::Null);
                }
                match mode {
                    0 => format!("{column} = {literal}"),
                    1 => format!("{column} <= {literal}"),
                    2 => format!("{column} >= {literal}"),
                    3 | 4 => {
                        detail = ConditionDetail::DateStart(literal);
                        if mode == 3 { "OID=0" } else { "OID<>0" }.into()
                    }
                    5 => format!("{column} < {literal}"),
                    6 => format!("{column} > {literal}"),
                    7 => format!("{column} <> {literal}"),
                    _ => return Err(Fault::api(7002, "")),
                }
            }
            2 | 3 => {
                // String and number-string fields share the matching rules,
                // but only the latter expose an inspectable Condition.
                let text = values[1].text();
                let wildcard = text.contains(['*', '?']);
                operation = (field.kind == 3).then(|| {
                    if mode == 0 && wildcard {
                        if text.strip_suffix('*').is_some_and(|s| !s.contains(['*', '?'])) { 3 } else { 4 }
                    } else { mode.saturating_sub(1) }
                });
                match mode {
                    0 if field.kind == 2 => {
                        list.condition_error = crate::ks::sql::list_context_error(&text)?;
                        if text.trim_matches(' ').is_empty() || list.condition_error[0] != 0 {
                            // A rejected context does not replace existing filters.
                            return Ok(Value::Null);
                        }
                        format!("CONTAINS({column},'{}')", text.replace('\'', "''"))
                    }
                    0 | 1 if mode == 1 || !wildcard =>
                        format!("{column} = '{}'", text.replace('\'', "''")),
                    0 | 5 => format!("{column} LIKE '{}'", text.replace('\'', "''")),
                    17 | 49 | 65 | 97 if field.kind == 3 => {
                        // Number-string AddCondition modes are one-based.
                        // Condition.Operation exposes the actual operator.
                        let op = match mode { 17 => ">", 49 => ">=", 65 => "<", _ => "<=" };
                        format!("{column} {op} '{}'", text.replace('\'', "''"))
                    }
                    129 if field.kind == 3 => {
                        // Inspection still exposes Operation 128. It is
                        // materialization that raises the missing-bound error.
                        detail = ConditionDetail::MissingBound;
                        String::new()
                    }
                    2 | 4 => {
                        let text = text.to_uppercase();
                        if wildcard {
                            list.literal_substrings.push((attr, text.clone(), mode == 4));
                        }
                        let start = if mode == 2 { "*" } else { "" };
                        format!("{column} LIKE '{start}{}*'", text.replace('\'', "''"))
                    }
                    _ => "OID=0".into(),
                }
            }
            5 => {
                let mut ids = if let Some(incoming) = incoming {
                    incoming.to_vec()
                } else {
                    let n = values[1].number()?;
                    if !n.is_finite() || n.fract() != 0.0 || n < 0.0 || n > u32::MAX as f64 {
                        return Err(Fault::api(7002, ""));
                    }
                    vec![n as u32]
                };
                // Mode 0 matches any supplied target. Mode 2 excludes all
                // supplied targets. Positive explicit modes intersect.
                if matches!(mode, 0 | 2) {
                    if let Some(i) = list.conditions.iter().position(|c| c.attr == attr
                        && c.operation == Some(mode) && matches!(c.detail, ConditionDetail::Links(_))) {
                        if let ConditionDetail::Links(existing) = list.conditions.remove(i).detail {
                            ids.extend(existing);
                            ids.sort_unstable();
                            ids.dedup();
                        }
                    }
                }
                let query = match ids.as_slice() {
                    [] => "OID=0".into(),
                    [id] if mode != 2 => format!("{column} = {id}"),
                    [id] => format!("{column} <> {id}"),
                    _ => {
                        let not = if mode == 2 { "NOT " } else { "" };
                        let values = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
                        format!("{column} {not}IN ({values})")
                    }
                };
                detail = ConditionDetail::Links(ids);
                query
            }
            _ => return Err("List equality for this field type is not implemented".into()),
        };
        list.conditions.push(ListCondition { attr, operation, detail, sql });
        *list.ids.borrow_mut() = None;
        Ok(Value::Null)
    }
}
