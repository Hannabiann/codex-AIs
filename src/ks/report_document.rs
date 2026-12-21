//! Detached documents used by the native registry generator. Locking these
//! containers never reserves an OID, and they cannot publish a DB4 write.
use super::*;

pub(super) fn object(fields: HashMap<String, Value>) -> Value {
    Value::Object(Rc::new(RefCell::new(fields)))
}
pub(super) fn map(value: &Value) -> Result<Object, Fault> {
    match value {
        Value::Object(m) | Value::ReadOnlyObject(m) | Value::Array(m) => { shared_graph::refresh(m)?; Ok(m.clone()) },
        _ => Err("Report object expected".into()),
    }
}
pub(super) fn number(m: &Object, key: &str, default: f64) -> Result<f64, Fault> {
    match m.borrow().get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => Ok(v.number()?),
    }
}
pub(super) fn collection(kind: &str, values: Vec<Value>) -> Value {
    let mut m = HashMap::from([
        ("\0report_collection".into(), Value::String(kind.into())),
        ("\0enumerate_numeric".into(), Value::Bool(true)),
        ("length".into(), Value::numeric(values.len() as f64)),
    ]);
    if kind=="parts"{
        for name in ["Width","BorderLeft","BorderTop","BorderRight","BorderBottom"]{
            m.insert(name.into(),Value::integer(0));
        }
    }
    m.extend(
        values
            .into_iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v)),
    );
    object(m)
}
// A large table can end with an arbitrarily long run of zero-cell rows.
// Keep their shared style, construct an independent row on indexed access,
// and preserve ordinals, length, insertion and removal for later KS.
pub(super) fn ensure_row(obj: &Object, key: &str) -> Result<(), Fault> {
    let Ok(index) = key.parse::<u32>() else {
        return Ok(());
    };
    let rows = obj.borrow();
    if rows.contains_key(key)
        || index.to_string() != key
        || index as f64
            >= rows
                .get("length")
                .map(Value::number)
                .transpose()?
                .unwrap_or_default()
    {
        return Ok(());
    }
    let Some(Value::Object(style)) = rows.get("\0empty_rows") else {
        return Ok(());
    };
    let row = collection("cells", Vec::new());
    map(&row)?.borrow_mut().extend(style.borrow().clone());
    drop(rows);
    obj.borrow_mut().insert(key.to_owned(), row);
    Ok(())
}
fn shift(m: &mut HashMap<String, Value>, start: usize, amount: usize, insert: bool) {
    if insert {
        let len = m.get("length").and_then(|v| v.number().ok()).unwrap_or(0.) as usize;
        if start == len {
            return;
        }
    }
    // Iterate stored keys, never a potentially very large implicit empty run.
    let mut positions = m
        .keys()
        .filter_map(|k| k.parse::<usize>().ok())
        .filter(|&i| i >= start)
        .collect::<Vec<_>>();
    positions.sort_unstable();
    if insert {
        positions.reverse();
    }
    for index in positions {
        if let Some(value) = m.remove(&index.to_string()) {
            if insert || index >= start + amount {
                let at = if insert {
                    index + amount
                } else {
                    index - amount
                };
                m.insert(at.to_string(), value);
            }
        }
    }
}
fn argument_index(value: &Value) -> Result<usize, Fault> {
    match value {
        Value::Number(Number::Integer(n)) => Ok(*n as u32 as usize),
        _ => Err(Fault::api(7002, "")),
    }
}
fn modify_table(m: &Object, method: &str, args: &[Value]) -> Result<Value, Fault> {
    let len = number(m, "length", 0.)? as usize;
    let rows = m
        .borrow()
        .get("\0report_collection")
        .is_some_and(|v| v.text() == "rows");
    if method == "Remove" {
        let i = argument_index(args.first().ok_or_else(|| Fault::api(7020, ""))?)?;
        if i >= len {
            return Ok(Value::Bool(false));
        }
        let count = args
            .get(1)
            .map(argument_index)
            .transpose()?
            .unwrap_or(1)
            .min(len - i);
        if count == 0 {
            return Ok(Value::Bool(true));
        }
        if rows {
            let key = (i + count - 1).to_string();
            ensure_row(m, &key)?;
            let row = map(m.borrow().get(&key).ok_or_else(|| Fault::api(604, ""))?)?;
            if number(&row, "length", 0.)? == 0. {
                return Err(Fault::api(604, ""));
            }
        }
        let mut data = m.borrow_mut();
        shift(&mut data, i, count, false);
        data.insert("length".into(), Value::integer((len - count) as i64));
        return Ok(Value::Bool(true));
    }
    let value = if rows {
        let cells = args.first().map(argument_index).transpose()?.unwrap_or(0);
        if cells > 4096 {
            return Err(Fault::api(604, ""));
        }
        let value = collection(
            "cells",
            (0..cells).map(|_| collection("parts", vec![])).collect(),
        );
        let row = map(&value)?;
        for name in ["Margin", "Gap"] {
            row.borrow_mut().insert(name.into(), Value::integer(0));
        }
        value
    } else {
        collection("parts", vec![])
    };
    let pos = args
        .get(usize::from(rows))
        .map(argument_index)
        .transpose()?
        .unwrap_or(len)
        .min(len);
    let mut data = m.borrow_mut();
    shift(&mut data, pos, 1, true);
    data.insert(pos.to_string(), value.clone());
    data.insert("length".into(), Value::integer((len + 1) as i64));
    Ok(value)
}
pub(super) fn elements(value: &Value) -> Result<Vec<Value>, Fault> {
    if let Value::RichField(f) = value {
        return Ok(f
            .borrow()
            .parts()?
            .iter()
            .cloned()
            .map(Value::Object)
            .collect());
    }
    let m = map(value)?;
    let m = m.borrow();
    if m.contains_key("\0empty_rows"){
        // All consumers here traverse concrete row content only (text,
        // styles, copying or RTF). Empty virtual rows have no such content.
        let mut entries=m.iter().filter_map(|(k,v)|k.parse::<usize>().ok().map(|i|(i,v.clone()))).collect::<Vec<_>>();
        entries.sort_unstable_by_key(|e|e.0);
        return Ok(entries.into_iter().map(|(_,v)|v).collect())
    }
    let n = m
        .get("length")
        .map(Value::number)
        .transpose()?
        .unwrap_or(0.0);
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > u32::MAX as f64 {
        return Err("Invalid report collection length".into());
    }
    (0..n as usize)
        .map(|i| {
            m.get(&i.to_string())
                .cloned()
                .ok_or_else(|| "Missing report element".into())
        })
        .collect()
}
fn append(target: &Value, value: Value) -> Result<(), Fault> {
    if let Value::RichField(f) = target {
        form_doc::RichText::push(f, map(&value)?)?;
    } else {
        let m = map(target)?;
        let n = number(&m, "length", 0.0)? as usize;
        let mut m = m.borrow_mut();
        m.insert(n.to_string(), value);
        m.insert("length".into(), Value::numeric(n as f64 + 1.0));
    }
    Ok(())
}
pub(super) fn text_object() -> Value {
    object(HashMap::from([
        ("\0text_object".into(), Value::Bool(true)),
        ("Type".into(), Value::numeric(1.0)),
        ("Format".into(), Value::integer(0)),
        (
            "Text".into(),
            InputStream::value(&[]),
        ),
        (
            "SetFontAttributes".into(),
            Value::Native("report.text.set_fonts".into()),
        ),
        ("GetFontAttrArray".into(), Value::Native("report.text.fonts".into())),
    ]))
}
pub(super) fn text_value(value: &Value) -> Result<String, Fault> {
    Ok(match value {
        Value::RichStream(s) | Value::TextStream(s) => s.borrow().clone(),
        Value::ReadStream(s) => crate::db::decode(&s.borrow().data),
        _ => return Err("Report text stream expected".into()),
    })
}
fn clone_part(value: &Value, depth: usize) -> Result<Value, Fault> {
    if depth > 32 {
        return Err("Report nesting limit".into());
    }
    let source = map(value)?;
    let source = source.borrow();
    match source
        .get("Type")
        .ok_or("Report part type missing")?
        .number()? as u32
    {
        1 => {
            let out = text_object();
            let m = map(&out)?;
            let mut m = m.borrow_mut();
            m.insert(
                "Format".into(),
                source.get("Format").cloned().unwrap_or(Value::numeric(0.0)),
            );
            let stream = source.get("Text").ok_or("Report text missing")?;
            let text = match stream {
                Value::ReadStream(s) => {
                    let s = s.borrow();
                    let value = InputStream::value(&s.data);
                    if let Value::ReadStream(copy) = &value {
                        copy.borrow_mut().encoded_extra = s.encoded_extra;
                    }
                    value
                }
                _ => Value::RichStream(Arc::new(super::super::shared_cell::Cell::new(text_value(stream)?))),
            };
            m.insert("Text".into(), text);
            if let Some(fonts) = source.get("\0fonts") {
                m.insert("\0fonts".into(), fonts.clone());
                let mut start = 0.0;
                let mut ranges = Vec::new();
                for run in elements(fonts)? {
                    let run = map(&run)?;
                    let count = number(&run, "count", 0.0)?;
                    let attrs = map(run
                        .borrow()
                        .get("attributes")
                        .ok_or("Report font attributes missing")?)?;
                    let mut attrs = attrs.borrow().clone();
                    attrs.insert("start".into(), Value::numeric(start));
                    attrs.insert("count".into(), Value::numeric(count));
                    ranges.push(object(attrs));
                    start += count;
                }
                let Value::Object(ranges) = collection("fonts", ranges) else {
                    unreachable!()
                };
                m.insert("\0font_ranges".into(), Value::Array(ranges));
            }
            if let Some(ranges) = source.get("\0font_ranges") {
                m.insert("\0font_ranges".into(), ranges.clone());
            }
            drop(m);
            Ok(out)
        }
        7 => {
            let mut rows = Vec::new();
            let original_rows=source.get("Rows").ok_or("Report rows missing")?;
            let row_obj=map(original_rows)?;
            let virtual_rows=row_obj.borrow().get("\0empty_rows").cloned();
            for row in elements(original_rows)? {
                let mut cells = Vec::new();
                for cell in elements(&row)? {
                    let parts = elements(&cell)?
                        .iter()
                        .map(|p| clone_part(p, depth + 1))
                        .collect::<Result<Vec<_>, _>>()?;
                    let copied = collection("parts", parts);
                    let source_cell = map(&cell)?;
                    let dest = map(&copied)?;
                    for key in [
                        "Width",
                        "BorderTop",
                        "BorderLeft",
                        "BorderBottom",
                        "BorderRight",
                    ] {
                        if let Some(v) = source_cell.borrow().get(key) {
                            dest.borrow_mut().insert(key.into(), v.clone());
                        }
                    }
                    cells.push(copied);
                }
                let copied = collection("cells", cells);
                let original = map(&row)?;
                for key in ["Gap", "Margin"] {
                    if let Some(v) = original.borrow().get(key) {
                        map(&copied)?.borrow_mut().insert(key.into(), v.clone());
                    }
                }
                rows.push(copied);
            }
            let copy=if let Some(style)=virtual_rows{
                let original=row_obj.borrow();
                let mut keys=original.keys().filter_map(|k|k.parse::<usize>().ok()).collect::<Vec<_>>();
                keys.sort_unstable();
                let t=collection("rows",vec![]);
                let obj=map(&t)?;
                let mut items=obj.borrow_mut();
                for (i,row)in keys.into_iter().zip(rows){items.insert(i.to_string(),row);}
                items.insert("\0empty_rows".into(),style);
                items.insert("length".into(),original["length"].clone());
                drop(items);
                t
            }else{collection("rows",rows)};
            Ok(object(HashMap::from([
                ("Type".into(), Value::numeric(7.0)),
                ("\0table_object".into(),Value::Bool(true)),
                ("Rows".into(), copy),
                (
                    "Format".into(),
                    source.get("Format").cloned().unwrap_or(Value::numeric(0.0)),
                ),
            ])))
        }
        kind => Err(format!("Report insertion type {kind} is not implemented").into()),
    }
}
// Fields with the same attribute can occur more than once. Store an
// ordered group only for duplicates; the common single-field case remains
// one direct lookup. The collection is local to this Document handle.
pub(super) fn text_fields(field: &Value) -> Result<Vec<Value>, Fault> {
    match field {
        Value::RichField(_) => Ok(vec![field.clone()]),
        Value::Array(_) => elements(field),
        _ => Err(Fault::api(7002, "Text field expected")),
    }
}

pub(super) fn field_handle(field: &Value) -> Result<Value, Fault> {
    let Value::RichField(f) = field else { return Err(Fault::api(7002, "")); };
    let shared = f.borrow_mut().share();
    Ok(Value::RichField(Rc::new(RefCell::new(form_doc::RichText {
        attr: f.borrow().attr, report: true, shared: Some(shared), ..Default::default()
    }))))
}

fn next_or_delete_text(fields: &Object, field: &Value, remove: bool) -> Result<Value, Fault> {
    let mut found = None;
    for (id, stored) in fields.borrow().iter() {
        let group = text_fields(stored)?;
        if let Some(i) = group.iter().position(|f| equal(f, field)) {
            found = Some((id.clone(), group, i));
            break;
        }
    }
    let Some((id, mut group, i)) = found else { return Ok(Value::Null); };
    if !remove {
        return group.get(i + 1).map(field_handle).transpose().map(|v| v.unwrap_or(Value::Null));
    }
    group.remove(i);
    let mut fields = fields.borrow_mut();
    match group.len() {
        0 => { fields.remove(&id); }
        1 => { fields.insert(id, group.remove(0)); }
        _ => { fields.insert(id, array(group)); }
    }
    Ok(Value::Bool(true))
}

fn stream_bytes(text: &Value) -> Result<Vec<u8>, Fault> {
    if let Value::ReadStream(s) = text { return Ok(s.borrow().data.clone()); }
    let string = text_value(text)?;
    let (bytes, _, lossy) = encoding_rs::WINDOWS_1251.encode(&string);
    if lossy { return Err(Fault::api(7002, "Text is not representable in CP1251")); }
    Ok(bytes.into_owned())
}

fn text_data(field: &Value) -> Result<crate::db::fields::Value, Fault> {
    let mut runs = Vec::new();
    let mut size = 0usize;
    for part in elements(field)? {
        let obj = map(&part)?;
        let part = obj.borrow();
        if part.get("Type").map(Value::number).transpose()? != Some(1.0)
            || part.contains_key("\0font_ranges") || part.contains_key("\0font_default") {
            // Keep table structure and styles via the same path as FromStream.
            drop(part);
            let writer = Rc::new(RefCell::new(HashMap::from([
                ("documentArea".into(), object(HashMap::new())),
                ("\0styles".into(), report_rtf::styles()),
            ])));
            let bytes = report_rtf::render(field, &writer)?;
            return Ok(crate::db::writer::rtf_import::parse(&bytes)?);
        }
        let bytes = stream_bytes(part.get("Text").ok_or("Missing text object stream")?)?;
        size = size.saturating_add(bytes.len());
        if size > crate::db::fields::MAX_FIELD || runs.len() >= u16::MAX as usize {
            return Err("Text field too large".into());
        }
        let format = part.get("Format").map(Value::number).transpose()?.unwrap_or(0.0);
        runs.push((format as i64 as u16, bytes));
    }
    Ok(crate::db::writer::text_paragraphs(runs)?)
}

fn text_length(v: &Value, depth: usize) -> Result<usize, Fault> {
    if depth > 32 { return Err("Report nesting limit".into()); }
    let mut len: usize = 0;
    for part in elements(v)? {
        let part = map(&part)?;
        let part = part.borrow();
        if let Some(t) = part.get("Text") {
            let n = match t {
                Value::ReadStream(s) => s.borrow().data.len(),
                _ => stream_bytes(t)?.len(),
            };
            len = len.checked_add(n).ok_or("Text length overflow")?;
        }
        if let Some(rows) = part.get("Rows") {
            for row in elements(rows)? {
                for cell in elements(&row)? {
                    len = len.checked_add(text_length(&cell, depth + 1)?).ok_or("Text length overflow")?;
                }
            }
        }
    }
    Ok(len)
}

fn document_record(props: &Object) -> Result<(u32, crate::db::fields::Record), Fault> {
    use crate::db::fields::{Field, Record, Value as Data};
    let p = props.borrow();
    let oid = p["NumDoc"].number()? as u32;
    let area = p["Area"].number()? as u16;
    let mut record = match p.get("\0scalar_draft") {
        Some(Value::EditDocument(draft)) => draft.borrow().record(),
        _ => Record { area, flags: 0, fields: Default::default() },
    };
    record.area = area;
    let list = Arc::make_mut(&mut record.fields);
    if oid != 0 && !list.iter().any(|f| f.id == 1024) {
        list.push(Field { id: 1024, wire_type: 5, value: Data::Integer(oid) });
    }
    for (key, group) in map(&p["\0fields"])?.borrow().iter() {
        let id = key.parse().map_err(|_| Fault::api(7002, "Invalid attribute"))?;
        for f in text_fields(group)? {
            if list.len() >= u16::MAX as usize { return Err("Too many fields in document".into()); }
            list.push(Field { id, wire_type: 4, value: text_data(&f)? });
        }
    }
    crate::db::writer::canonicalize(&mut record);
    Ok((oid, record))
}

impl Runtime<'_> {
    pub(super) fn new_report_document(&self) -> Result<Value, Fault> {
        let properties = Rc::new(RefCell::new(HashMap::from([
                ("\0report".into(), Value::Bool(true)),
                ("\0fields".into(), object(HashMap::new())),
                ("Base".into(), self.database_for(0)?),
                ("Area".into(), Value::numeric(65535.0)),
                ("NumDoc".into(), Value::numeric(0.0)),
                ("Ver".into(), Value::integer(0)),
                ("Locked".into(), Value::Bool(false)),
            ])));
        self.track_document_properties(&properties);
        Ok(Value::TempDocument(TempDocument::new(properties)))
    }
    pub(super) fn report_document_call(
        &mut self,
        doc: Rc<TempDocument>,
        method: &str,
        args: &[Value],
    ) -> Result<Value, Fault> {
        let props = doc.borrow().properties.clone();
        let read = props.borrow().get("\0read_draft").cloned();
        if let Some(Value::EditDocument(draft)) = read { return self.edit_call(draft, method, args); }
        if method == "SaveTo" {
            let (oid, record) = document_record(&props)?;
            return self.save_kod_document(oid, &record, args);
        }
        if method == "TextLength" {
            let fields = map(&props.borrow()["\0fields"])?;
            let mut length = 0usize;
            for group in fields.borrow().values() {
                for field in text_fields(group)? {
                    length = length.checked_add(text_length(&field, 0)?).ok_or("Text too long")?;
                }
            }
            return Ok(Value::numeric(length as f64));
        }
        if matches!(method, "Next" | "DeleteField") {
            if let Some(field @ Value::RichField(_)) = args.first() {
                let fields = map(&props.borrow()["\0fields"])?;
                let result = next_or_delete_text(&fields, field, method == "DeleteField")?;
                if method == "DeleteField" && result.truth() {
                    props.borrow_mut().insert("\0updated".into(), Value::Bool(true));
                }
                return Ok(result);
            }
            let scalar = props.borrow().get("\0scalar_draft").cloned();
            if let Some(Value::EditDocument(draft)) = scalar { return self.edit_call(draft, method, args); }
            if method == "Next" {
                document_fields::next_arg(args)?;
                return Ok(Value::Null);
            }
        }
        if method == "TestRead" {
            let mut draft = document_write::Draft::new(0, None);
            draft.properties = props.clone();
            let draft = draft.handle();
            let result = self.edit_call(draft.clone(), method, args)?;
            doc.borrow_mut().compiled.clear();
            props.borrow_mut().remove("\0scalar_draft");
            props.borrow_mut().insert("\0fields".into(), object(HashMap::new()));
            props.borrow_mut().insert("\0read_draft".into(), Value::EditDocument(draft));
            return Ok(result);
        }
        if matches!(method, "Attr" | "NewField") {
            let read = props.borrow().get("\0read_draft").cloned();
            if let Some(Value::EditDocument(draft)) = read { return self.edit_call(draft, method, args); }
        }
        if matches!(method, "Compile" | "Execute") {
            if args.is_empty() || args.len() > 2 {
                return Err("temporary document method arguments".into());
            }
            let key = {
                let p = props.borrow();
                if matches!(args[0], Value::Number(_)) {
                    args[0].text()
                } else {
                    let structure = self.member(p["Base"].clone(), "Struct".into())?;
                    let area = self.member(structure, p["Area"].text())?;
                    self.member(self.member(area, args[0].text())?, "Attr".into())?.text()
                }
            };
            if method == "Execute" {
                let code = doc.borrow().compiled.get(&key).cloned();
                return self.execute_memory_program(code, args.get(1).cloned().unwrap_or(Value::TempDocument(doc)));
            }
            doc.borrow_mut().compiled.remove(&key);
            let field = self.report_document_call(doc.clone(), "Attr", &[args[0].clone(), Value::Bool(false), Value::integer(4)])?;
            let mut source = String::new();
            for part in elements(&field)? {
                let part = map(&part)?;
                let part = part.borrow();
                if part.get("Type").map(Value::number).transpose()?.unwrap_or(0.0) != 1.0 {
                    return Err("temporary script requires plain text parts".into());
                }
                source.push_str(&text_value(part.get("Text").ok_or("temporary script text missing")?)?);
            }
            let code = crate::ks::compiler::compile(&source).map_err(|e| Fault::api(7005, e))?;
            doc.borrow_mut().compiled.insert(key, code);
            return Ok(Value::Bool(true));
        }
        if matches!(method, "Lock" | "Unlock") && args.is_empty() {
            if method == "Lock" && props.borrow().get("Area").map(Value::number)
                .transpose()?.is_none_or(|area| area == f64::from(u16::MAX)) {
                return Err(Fault::api(695, "No writable volume for this document area"));
            }
            props
                .borrow_mut()
                .insert("Locked".into(), Value::Bool(method == "Lock"));
            return Ok(Value::Bool(true));
        }
        // The report scripts lock an anonymous area-0 document, build a rich
        // text field, Write/Unlock it, parse the field and Delete the buffer.
        // This is a request-local lifetime. Never reserve a DB4 identity, or
        // turn a write to an actual OID into an apparent success.
        if matches!(method, "Write" | "Delete")
            && args.is_empty()
            && !self.document_write_allowed
            && crate::db::writer::report::active()
        {
            let mut p = props.borrow_mut();
            if p["Area"].number()? == 0.0 && p["NumDoc"].number()? == 0.0 {
                if method == "Delete" {
                    p.remove("\0scalar_draft");
                    p.insert("\0fields".into(), object(HashMap::new()));
                    p.insert("Locked".into(), Value::Bool(false));
                    drop(p);
                    doc.borrow_mut().compiled.clear();
                    return Ok(Value::Bool(true));
                }
                if !matches!(p.get("Locked"), Some(Value::Bool(true))) {
                    return Err(Fault::api(658, "Document must be locked before writing"));
                }
                let fields = map(&p["\0fields"])?;
                if fields.borrow().contains_key("4") {
                    return Ok(Value::Bool(true));
                }
            }
        }
        if !matches!(method, "NewField" | "Attr") || args.is_empty() || args.len() > 3 {
            return Err(
                "Detached report documents cannot be saved; expected Attr or NewField".into(),
            );
        }
        let p = props.borrow();
        let (key, mut kind) = if method == "NewField" {
            let Value::Database(base) = &p["Base"] else { return Err("Report database missing".into()); };
            let (id, kind) = self.new_field_definition(Self::db_scope(base)?, p["Area"].number()? as u16, args)?;
            (id.to_string(), kind)
        } else if let Some((id, kind)) = document_fields::explicit_field(args)? {
            (id.to_string(), kind)
        } else {
            let Value::Database(base) = &p["Base"] else { return Err("Report database missing".into()); };
            let scope = Self::db_scope(base)?;
            let area = p["Area"].number()? as u16;
            let Some((id, kind)) = self.field_definition(scope, area, &args[0])? else {
                if method == "Attr" { return Ok(Value::Null); }
                return Err(Fault::api(7002, ""));
            };
            (id.to_string(), kind)
        };
        if method == "NewField" {
            if let Some(explicit) = args.get(2).filter(|v| !matches!(v, Value::Null)) {
                let n = explicit.number()?;
                if !n.is_finite() || n.fract() != 0.0 || !(0.0..=65535.0).contains(&n) {
                    return Err("Invalid explicit NewField type".into());
                }
                kind = n as u16;
                if !matches!(kind, 1|2|3|4|5|8|12|13|14) { return Err("Unsupported explicit NewField type".into()); }
            }
        }
        if method == "Attr" && args.get(2).is_some_and(|v| v.number().ok()!=Some(kind as f64)) {
            return Ok(Value::Null);
        }
        let fields = map(&p["\0fields"])?;
        if kind != 4 {
            let area = p["Area"].clone();
            let draft = p.get("\0scalar_draft").cloned();
            drop(p);
            let draft = match draft {
                Some(Value::EditDocument(draft)) => draft,
                _ => {
                    let Value::EditDocument(draft) = self.new_edit_document_in(0)? else { unreachable!() };
                    props.borrow_mut().insert("\0scalar_draft".into(), Value::EditDocument(draft.clone()));
                    draft
                }
            };
            // A fresh detached document needs no schema merely to hold data.
            // Changing to an actual area still goes through normal validation.
            if draft.borrow().area as f64 != area.number()? {
                self.edit_set(draft.clone(), "Area", area)?;
            }
            return self.edit_call(draft, method, args);
        }
        if method == "Attr" {
            let group = fields.borrow().get(&key).cloned();
            return match group {
                None => Ok(Value::Null),
                Some(value @ Value::RichField(_)) => field_handle(&value),
                Some(value) => text_fields(&value)?.first().map(field_handle)
                    .transpose().map(|f| f.unwrap_or(Value::Null)),
            };
        }
        if args.get(1).is_some_and(|v| !matches!(v, Value::Null)) {
            return Err("Report text field requires InsertText".into());
        }
        let value = Value::RichField(Rc::new(RefCell::new(form_doc::RichText {
            attr: key.parse().map_err(|_| Fault::api(7002, "Invalid field number"))?,
            report: true,
            ..Default::default()
        })));
        let mut store = fields.borrow_mut();
        if let Some(group) = store.get_mut(&key) {
            match group {
                Value::RichField(_) => *group = array([group.clone(), value.clone()]),
                Value::Array(_) => append(group, value.clone())?,
                _ => return Err(Fault::api(7002, "Invalid text field")),
            }
        } else {
            store.insert(key, value.clone());
        }
        drop(store);
        drop(p);
        props.borrow_mut().insert("\0updated".into(), Value::Bool(true));
        Ok(value)
    }
    pub(super) fn report_collection_call(&self,method:&str,target:Value,args:&[Value])->Result<Value,Fault> {
        let object=match &target {Value::Object(o)|Value::Array(o)|Value::ReadOnlyObject(o)=>Some(o.clone()),_=>None};
        let change=shared_graph::Mutation::begin(object.as_ref(),None)?;
        let result=self.report_collection_call_inner(method,target,args);
        change.finish(result)
    }
    fn report_collection_call_inner(
        &self,
        method: &str,
        target: Value,
        args: &[Value],
    ) -> Result<Value, Fault> {
        match method {
            "InsertText" | "InsertTable" | "Insert" => {
                let part = match (method, args) {
                    ("InsertText", []) => text_object(),
                    ("InsertTable", []) => object(HashMap::from([
                        ("Type".into(), Value::numeric(7.0)),
                        ("\0table_object".into(),Value::Bool(true)),
                        ("Format".into(),Value::integer(0)),
                        ("Rows".into(), collection("rows", vec![])),
                    ])),
                    ("Insert", [source]) => clone_part(source, 0)?,
                    _ => return Err("Invalid report insertion arguments".into()),
                };
                append(&target, part.clone())?;
                Ok(part)
            }
            "TextLength" =>
                Ok(Value::numeric(text_length(&target, 0)? as f64)),
            "Add" | "Remove" => modify_table(&map(&target)?,method,args),
            _ => Err("Unsupported report collection method".into()),
        }
    }
}
