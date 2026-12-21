//! KS views over stored report headings. Mutations affect the view only.
use super::*;
fn array(items: Vec<Value>) -> Value {
    let mut map = HashMap::new();
    map.insert("length".into(), Value::numeric(items.len() as f64));
    for (i, v) in items.into_iter().enumerate() {
        map.insert(i.to_string(), v);
    }
    Value::Array(Rc::new(RefCell::new(map)))
}
fn object(map: HashMap<String, Value>) -> Value {
    Value::ReadOnlyObject(Rc::new(RefCell::new(map)))
}
pub(super) fn item(item: &crate::rich_text::Item, bytes: &[u8], scope: u32) -> Result<Value, Fault> {
    use crate::rich_text::Item;
    let mut map = HashMap::new();
    match item {
        Item::Inline { text, pictures } => {
            let result = self::item(text, bytes, scope)?;
            if let Value::ReadOnlyObject(ref o) = result {
                let images = pictures.iter().map(|(_, pic)|super::picture::object(pic))
                    .collect::<Result<Vec<_>,_>>()?;
                o.borrow_mut().insert("inline".into(),array(images));
            }
            return Ok(result);
        }
        Item::ObjectList { area, ids } => {
            map.insert("\0typename".into(), Value::String("ListObject".into()));
            map.insert("Type".into(), Value::integer(3));
            map.insert("Area".into(), Value::integer(*area as i64));
            map.insert("List".into(), Value::List(Rc::new(super::super::shared_cell::LocalCell::new(
                record_list::RecordList {
                    scope, area:*area, order:None, conditions:Vec::new(),
                    condition_error: [0; 3],
                    literal_substrings:Vec::new(), query_all:false,
                    ids:record_list::ListIds::new(Some(ids.clone())),
                }
            ))));
        }
        Item::Text {
            format,
            start,
            length,
            styles,
            font_attributes,
        } => {
            let input = bytes
                .get(*start..start + length)
                .ok_or("report text outside field")?;
            let mut plain = Vec::new();
            let mut spans = Vec::new();
            let mut stack = Vec::new();
            let mut next = 0usize;
            for (pos, &b) in input.iter().enumerate() {
                match b {
                    0 => {
                        stack.push((next, pos));
                        next += 1;
                    }
                    1 => {
                        // Native GetFontAttrArray ends each attribute at the
                        // first following close marker, including nested runs.
                        for (index, start) in stack.drain(..) {
                            if font_attributes.binary_search(&index).is_ok() {
                                spans.push((start, pos - start, styles[index]));
                            }
                        }
                    }
                    _ => plain.push(b),
                }
            }
            // Native offsets include the opening control byte and exclude
            // the closing one. Link/section markers do not create font spans.
            spans.sort_unstable_by_key(|&(pos, _, _)| pos);
            let runs = spans.into_iter().map(|(pos, count, flags)| {
                let mut attrs: HashMap<String, Value> = ["bold", "italic", "underline", "strikeout"]
                    .iter().enumerate()
                    .map(|(i, name)| (name.to_string(), Value::Bool(flags & (1 << i) != 0)))
                    .collect();
                attrs.insert("\0font_attribute".into(), Value::Bool(true));
                object(HashMap::from([
                    ("pos".into(), Value::integer(pos as i64)),
                    ("count".into(), Value::integer(count as i64)),
                    ("attributes".into(), object(attrs)),
                ]))
            }).collect();
            map.insert("Type".into(), Value::numeric(1.0));
            map.insert("Format".into(), Value::numeric(*format as f64));
            let stream = InputStream::value(&plain);
            if let Value::ReadStream(s) = &stream {
                s.borrow_mut().encoded_extra = input.len() - plain.len();
            }
            map.insert("Text".into(), stream);
            map.insert("\0fonts".into(), array(runs));
            map.insert(
                "GetFontAttrArray".into(),
                Value::Native("report.text.fonts".into()),
            );
        }
        Item::Table { format, rows, children } => {
            let mut out = Vec::new();
            let mut at = 0;
            for row in rows {
                let mut cells = Vec::new();
                for cell in &row.cells {
                    let child = children
                        .get(at..at + cell.count)
                        .ok_or("report table child range")?;
                    at += cell.count;
                    let value = array(
                        child
                            .iter()
                            .map(|v| item_value(v, bytes, scope))
                            .collect::<Result<Vec<_>, _>>()?,
                    );
                    if let Value::Array(a) = &value {
                        a.borrow_mut()
                            .insert("\0enumerate_numeric".into(), Value::Bool(true));
                        a.borrow_mut()
                            .insert("Width".into(), Value::numeric(cell.width as f64));
                        for (bit, name) in
                            ["BorderTop", "BorderLeft", "BorderBottom", "BorderRight"]
                                .iter()
                                .enumerate()
                        {
                            a.borrow_mut().insert(
                                (*name).into(),
                                Value::numeric(if cell.borders & (1 << bit) != 0 {
                                    1.0
                                } else {
                                    0.0
                                }),
                            );
                        }
                    }
                    cells.push(value);
                }
                let value = array(cells);
                if let Value::Array(a) = &value {
                    a.borrow_mut()
                        .insert("\0enumerate_numeric".into(), Value::Bool(true));
                    a.borrow_mut()
                        .insert("Gap".into(), Value::numeric(row.padding as f64));
                    a.borrow_mut()
                        .insert("Margin".into(), Value::numeric(row.margin as f64));
                }
                out.push(value);
            }
            if at != children.len() {
                return Err("report table has unassigned child objects".into());
            }
            map.insert("\0typename".into(), Value::String("TableObject".into()));
            map.insert("Type".into(), Value::numeric(7.0));
            map.insert("Format".into(), Value::integer(*format as i64));
            map.insert("Rows".into(), array(out));
        }
        Item::Picture { .. } => return super::picture::object(item),
    }
    Ok(object(map))
}
fn item_value(value: &crate::rich_text::Item, bytes: &[u8], scope: u32) -> Result<Value, Fault> {
    item(value, bytes, scope)
}

pub(super) fn font_attributes(receiver: Option<Value>, args: &[Value]) -> Result<Value, Fault> {
    let Some(Value::ReadOnlyObject(o) | Value::Object(o)) = receiver else {
        return Err("text font receiver missing".into());
    };
    let integer = |index: usize, default: i64| match args.get(index) {
        None => Ok(default),
        Some(Value::Number(Number::Integer(n))) => Ok(*n as i32 as i64),
        _ => Err(Fault::api(7002, "Type mismatch")),
    };
    let start = integer(0, 0)?;
    let end = start + integer(1, i32::MAX as i64)?;
    let fonts = if let Some(fonts) = o.borrow().get("\0fonts").cloned() {
        Some(fonts)
    } else if o.borrow().contains_key("\0font_ranges") {
        let ranges = o.borrow().get("\0font_ranges").cloned().unwrap();
        let mut spans = Vec::new();
        for (i, range) in report_document::elements(&ranges)?.into_iter().enumerate() {
            let attrs = report_document::map(&range)?;
            let mut attrs = attrs.borrow().clone();
            let start = attrs.remove("start").ok_or("font start missing")?.number()? as i64;
            let count = attrs.remove("count").ok_or("font count missing")?.number()? as i64;
            attrs.insert("\0font_attribute".into(), Value::Bool(true));
            spans.push(object(HashMap::from([
                ("pos".into(), Value::integer(start + 2 * i as i64)),
                ("count".into(), Value::integer(count + 1)),
                ("attributes".into(), object(attrs)),
            ])));
        }
        Some(array(spans))
    } else { None };
    let mut runs = Vec::new();
    if let Some(Value::Array(fonts)) = fonts {
        let fonts = fonts.borrow();
        let len = fonts.get("length").map_or(0., |v| v.number().unwrap_or(0.)) as usize;
        for i in 0..len {
            let Some(Value::ReadOnlyObject(run)) = fonts.get(&i.to_string()) else { continue; };
            let run = run.borrow();
            let pos = run["pos"].number()? as i64;
            let count = run["count"].number()? as i64;
            let from = pos.max(start);
            let to = (pos + count).min(end);
            if from < to {
                let mut clipped = run.clone();
                clipped.insert("pos".into(), Value::integer(from));
                clipped.insert("count".into(), Value::integer(to - from));
                runs.push(object(clipped));
            }
        }
    }
    Ok(array(runs))
}
