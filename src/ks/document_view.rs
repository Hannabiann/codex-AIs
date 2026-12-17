//! The native Fields collection follows the handle, even across TestRead.
//! It exposes physical fields, including the identity link and empty dates.
//! Attr() and Next() keep their separate schema and link checks.
use super::*;
use crate::db::fields::Record;
use document_write::{Edit, WritableField};

pub(super) fn view(owner: &Value) -> Value {
    Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
        (
            "\0typename".to_string(),
            Value::String("FieldsArray".into()),
        ),
        ("\0field_owner".to_string(), owner.clone()),
    ]))))
}

pub(super) fn owner(o: &Object) -> Option<Value> {
    o.borrow().get("\0field_owner").cloned()
}

fn draft(doc: &Value) -> Option<Edit> {
    match doc {
        Value::EditDocument(d) => Some(d.clone()),
        _ => match doc.document_properties()?.borrow().get("\0read_draft") {
            Some(Value::EditDocument(d)) => Some(d.clone()),
            _ => None,
        },
    }
}

fn scalar(p: &Object) -> Option<Edit> {
    match p.borrow().get("\0scalar_draft") {
        Some(Value::EditDocument(d)) => Some(d.clone()),
        _ => None,
    }
}

fn rich_fields(p: &Object) -> Result<Vec<Value>, Fault> {
    let Some(Value::Object(fields)) = p.borrow().get("\0fields").cloned() else {
        return Ok(vec![]);
    };
    let mut out = Vec::new();
    for group in fields.borrow().values() {
        out.extend(report_document::text_fields(group)?);
    }
    Ok(out)
}

fn streams(p: &Object, clear: bool) -> Result<bool, Fault> {
    for f in rich_fields(p)? {
        let Value::RichField(f) = f else { continue };
        let f = f.borrow();
        for n in 0..f.len()? {
            let Some(part) = f.at(n)? else { continue };
            if let Some(Value::ReadStream(stream)) = part.borrow().get("Text") {
                let mut data = stream.borrow_mut();
                if clear {
                    data.changed = false;
                } else if data.changed {
                    return Ok(true);
                }
            };
        }
    }
    Ok(false)
}

pub(super) fn update_flag(doc: &Value) -> Result<bool, Fault> {
    if let Some(d) = draft(doc) {
        return Ok(d.borrow().is_updated());
    }
    let props = doc
        .document_properties()
        .ok_or_else(|| Fault::api(7002, ""))?;
    if props.borrow().get("\0updated").is_some_and(Value::truth)
        || scalar(&props).is_some_and(|d| d.borrow().is_updated())
    {
        return Ok(true);
    }
    streams(&props, false)
}

pub(super) fn set_update_flag(doc: &Value, value: &Value) -> Result<(), Fault> {
    let Value::Bool(flag) = value else {
        return Err(Fault::api(7002, ""));
    };
    if let Some(d) = draft(doc) {
        d.borrow_mut().set_updated(*flag);
    } else {
        let props = doc
            .document_properties()
            .ok_or_else(|| Fault::api(7002, ""))?;
        if !*flag {
            streams(&props, true)?;
            if let Some(d) = scalar(&props) {
                d.borrow_mut().set_updated(false);
            }
        }
        props.borrow_mut().insert("\0updated".into(), value.clone());
    }
    Ok(())
}

fn has_fonts(record: &Record) -> Result<bool, Fault> {
    for f in record
        .fields
        .iter()
        .filter(|f| f.wire_type == 4 && f.id < 0xf000)
    {
        if crate::rich_text::field_items(f)?.iter().any(|item| {
            matches!(item,
            crate::rich_text::Item::Text { font_attributes, .. } if !font_attributes.is_empty())
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn query(method: &str) -> bool {
    matches!(
        method,
        "Fields" | "inOperUpd" | "ThereIsFontAttrs" | "Repair"
    )
}

impl Runtime<'_> {
    pub(super) fn inspect_document(&self, doc: Value, method: &str) -> Result<Value, Fault> {
        if method == "Fields" {
            return Ok(view(&doc));
        }
        let (scope, oid) = doc
            .document_identity()
            .ok_or_else(|| Fault::api(7002, ""))?;
        if method == "Repair" {
            // The result is whether a damaged text object was changed.
            // A scalar-only or valid document needs no repair. Never report
            // success after a failed TestRead or a broken object descriptor.
            let record = if let Some(draft) = draft(&doc) {
                let d = draft.borrow();
                if d.test_read_failed {
                    return Err(Fault::api(650, "Unreadable document"));
                }
                d.record()
            } else if oid != 0 {
                self.read_document(oid, scope)?
            } else {
                return Ok(Value::Bool(false));
            };
            for field in record
                .fields
                .iter()
                .filter(|f| f.wire_type == 4 && f.id < 0xf000)
            {
                crate::rich_text::field_items(field).map_err(|e| Fault::api(650, e))?;
            }
            return Ok(Value::Bool(false));
        }
        if method == "inOperUpd" {
            let value = oid == 0
                || self
                    .dbhost
                    .as_ref()
                    .ok_or("Missing database")?
                    .borrow()
                    .in_oper_update(scope, oid)?;
            return Ok(Value::Bool(value));
        }
        if let Some(d) = draft(&doc) {
            return Ok(Value::Bool(has_fonts(&d.borrow().record())?));
        }
        if let Value::TempDocument(_) = doc {
            let p = doc.document_properties().unwrap();
            for f in rich_fields(&p)? {
                let Value::RichField(f) = f else { continue };
                let f = f.borrow();
                if f.attr >= 0xf000 {
                    continue;
                }
                for n in 0..f.len()? {
                    let Some(part) = f.at(n)? else { continue };
                    let part = part.borrow();
                    for key in ["\0fonts", "\0font_ranges"] {
                        if let Some(a) = part.get(key) {
                            if !report_document::elements(a)?.is_empty() {
                                return Ok(Value::Bool(true));
                            }
                        }
                    }
                }
            }
            return Ok(Value::Bool(false));
        }
        Ok(Value::Bool(has_fonts(&self.read_document(oid, scope)?)?))
    }

    pub(super) fn fields_len(&self, doc: &Value) -> Result<usize, Fault> {
        if let Some(d) = draft(doc) {
            return Ok(d.borrow().slots().count());
        }
        if let Value::Document(oid, scope, _) = doc {
            return Ok(self.read_document(*oid, *scope)?.fields.len());
        }
        let p = doc
            .document_properties()
            .ok_or_else(|| Fault::api(7002, ""))?;
        let n = scalar(&p).map_or(0, |d| d.borrow().slots().count());
        Ok(n + rich_fields(&p)?.len())
    }

    pub(super) fn fields_get(&self, doc: Value, key: &str) -> Result<Value, Fault> {
        let Ok(n) = key.parse::<usize>() else {
            return Ok(Value::Null);
        };
        let mut edit = draft(&doc);
        if edit.is_none() {
            if let Value::Document(oid, scope, _) = &doc {
                let record = Arc::new(self.read_document(*oid, *scope)?);
                if n >= record.fields.len() {
                    return Ok(Value::Null);
                }
                let mut indexes = (0..record.fields.len()).collect::<Vec<_>>();
                indexes.sort_by_key(|i| {
                    let f = &record.fields[*i];
                    (f.wire_type, f.id)
                });
                return self.wrap_field(
                    document_fields::Field {
                        display: String::new(),
                        oid: *oid,
                        scope: *scope,
                        record,
                        index: indexes[n],
                        text_items: Default::default(),
                    },
                    false,
                );
            }
        }
        let mut slots = Vec::new();
        if edit.is_none() {
            let p = doc
                .document_properties()
                .ok_or_else(|| Fault::api(7002, ""))?;
            edit = scalar(&p);
            for field in rich_fields(&p)? {
                if let Value::RichField(f) = &field {
                    let id = f.borrow().attr;
                    slots.push(((4, id), 0, Some(field)));
                }
            }
        }
        if let Some(d) = &edit {
            slots.extend(
                d.borrow()
                    .slots()
                    .map(|(kind, id, i)| ((kind, id), i, None)),
            );
        }
        if n >= slots.len() {
            return Ok(Value::Null);
        }
        slots.sort_by_key(|slot| slot.0);
        let (_, index, field) = slots.swap_remove(n);
        if let Some(field) = field {
            return report_document::field_handle(&field);
        }
        let doc = edit.ok_or_else(|| Fault::api(7002, ""))?;
        let epoch = doc.borrow().epoch.clone();
        Ok(Value::WritableField(Rc::new(WritableField {
            identity: Arc::new(()),
            epoch,
            doc,
            index,
        })))
    }
}
