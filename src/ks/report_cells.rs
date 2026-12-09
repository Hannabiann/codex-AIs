//! Font ranges of transient text objects, and registry filter-only detection.
use super::*;

impl Runtime<'_> {
    pub(super) fn registry_is_filter_only(&self, owner: &Value) -> Result<bool, Fault> {
        let Value::Document(oid, scope, _) = self.member(owner.clone(), "dRegistry".into())? else {
            return Ok(false);
        };
        // These vendor leaf records exist only to expose date controls in the
        // parent form. Their generation query ignores the date and selects the
        // whole document area, although they have no heading, columns or child
        // reports. Check the record shape so later edited definitions still run.
        if !matches!(oid, 705000905 | 705000963) {
            return Ok(false);
        }
        let record = self.read_document(oid, scope)?;
        if record.area != 6350 || record.fields.iter().any(|f| matches!(f.id, 10 | 12 | 13)) {
            return Ok(false);
        }
        for field in record.fields.iter().filter(|f| matches!(f.id, 4 | 9)) {
            if field.wire_type == 4 {
                if !crate::document::bytes(field)?.is_empty() {
                    return Ok(false);
                }
            } else {
                return Ok(false);
            }
        }
        Ok(true)
    }
    pub(super) fn report_set_font_attributes(&self,receiver:Option<Value>,values:&[Value])->Result<Value,Fault> {
        let object=match &receiver {Some(Value::Object(o))=>Some(o.clone()),_=>None};
        let change=shared_graph::Mutation::begin(object.as_ref(),None)?;
        let result=self.report_set_font_attributes_inner(receiver,values);
        change.finish(result)
    }
    fn report_set_font_attributes_inner(
        &self,
        receiver: Option<Value>,
        values: &[Value],
    ) -> Result<Value, Fault> {
        let Some(Value::Object(object)) = receiver else {
            return Err("text font receiver missing".into());
        };
        if !(1..=3).contains(&values.len()) {
            return Err("SetFontAttributes expects attributes, start[, count]".into());
        }
        let (Value::Object(attributes) | Value::ReadOnlyObject(attributes)) = &values[0] else {
            return Err(Fault::api(7002, "Type mismatch"));
        };
        if !attributes.borrow().get("\0font_attribute").is_some_and(Value::truth) {
            return Err(Fault::api(7002, "Type mismatch"));
        }
        let length = match object.borrow().get("Text") {
            Some(Value::ReadStream(text)) => text.borrow().data.len(),
            Some(Value::TextStream(text) | Value::RichStream(text)) => {
                text.borrow().chars().count()
            }
            _ => return Err("text stream missing".into()),
        };
        let old = object.borrow().get("\0font_ranges").cloned();
        let mut ranges = if let Some(old) = old {
            report_document::elements(&old)?.into_iter().map(|range| {
                let range = report_document::map(&range)?;
                let start = report_document::number(&range, "start", 0.0)? as usize;
                let count = report_document::number(&range, "count", 0.0)? as usize;
                let attrs = range.borrow().clone();
                Ok((start, count, attrs))
            }).collect::<Result<Vec<_>, Fault>>()?
        } else { Vec::new() };
        let encoded_length = length + 2 * ranges.len();
        let start = values.get(1).map(Value::number).transpose()?.unwrap_or(0.0);
        let count = values
            .get(2)
            .map(Value::number)
            .transpose()?
            .unwrap_or(encoded_length as f64 - start);
        if !start.is_finite()
            || !count.is_finite()
            || start < 0.0
            || count < 0.0
            || start.fract() != 0.0
            || count.fract() != 0.0
            || start + count > encoded_length as f64
        {
            return Err("font range outside text".into());
        }
        // Positions count native opening/closing font markers. Keep plain
        // ranges for renderers and translate only at the public API boundary.
        let plain_position = |encoded: usize| {
            let mut extra = 0;
            for (index, (start, count, _)) in ranges.iter().enumerate() {
                let open = start + 2 * index;
                let close = open + count + 1;
                if open < encoded { extra += 1; }
                if close < encoded { extra += 1; }
            }
            encoded.saturating_sub(extra).min(length)
        };
        let from = plain_position(start as usize);
        let to = plain_position((start + count) as usize);
        if from >= to { return Ok(Value::Null); }
        let mut updated = Vec::new();
        for (start, count, attrs) in ranges.drain(..) {
            let end = start + count;
            if end <= from || start >= to {
                updated.push((start, count, attrs));
            } else {
                if start < from { updated.push((start, from - start, attrs.clone())); }
                if end > to { updated.push((to, end - to, attrs)); }
            }
        }
        updated.push((from, to - from, attributes.borrow().clone()));
        updated.sort_by_key(|r| r.0);
        let extra = updated.len() * 2;
        let runs = updated.into_iter().map(|(start, count, mut attrs)| {
            attrs.insert("start".into(), Value::integer(start as i64));
            attrs.insert("count".into(), Value::integer(count as i64));
            report_document::object(attrs)
        }).collect();
        let mut object = object.borrow_mut();
        object.insert("\0font_ranges".into(), report_document::collection("font-ranges", runs));
        object.remove("\0fonts");
        if let Some(Value::ReadStream(stream)) = object.get("Text") {
            stream.borrow_mut().encoded_extra = extra;
        }
        Ok(Value::Null)
    }
}

pub(super) fn formatted_text(text: &str, ranges: Option<&Value>) -> Result<String, Fault> {
    let Some(Value::Array(ranges) | Value::Object(ranges)) = ranges else {
        return Ok(escape_text(text));
    };
    let chars = text.chars().collect::<Vec<_>>();
    if chars.len() > 4 * 1024 * 1024 {
        return Err("formatted text length limit".into());
    }
    let mut flags = vec![0u8; chars.len()];
    let ranges = ranges.borrow();
    for i in 0..ranges["length"].number()? as usize {
        let Some(Value::Object(run)) = ranges.get(&i.to_string()) else {
            return Err("invalid font range".into());
        };
        let run = run.borrow();
        let start = run["start"].number()? as usize;
        let count = run["count"].number()? as usize;
        let end = start.checked_add(count).ok_or("font range overflow")?;
        let span = flags.get_mut(start..end).ok_or("font range outside text")?;
        for (bit, name) in ["bold", "italic", "underline", "strikeout"]
            .iter()
            .enumerate()
        {
            if let Some(value) = run.get(*name) {
                for flag in span.iter_mut() {
                    if value.truth() {
                        *flag |= 1 << bit
                    } else {
                        *flag &= !(1 << bit)
                    }
                }
            }
        }
    }
    let mut out = String::new();
    let tags = ["B", "I", "U", "S"];
    let mut start = 0;
    while start < chars.len() {
        let mut end = start + 1;
        while end < chars.len() && flags[end] == flags[start] {
            end += 1;
        }
        for (bit, tag) in tags.iter().enumerate() {
            if flags[start] & (1 << bit) != 0 {
                out.push_str(&format!("<{tag}>"));
            }
        }
        out.push_str(&escape_text(&chars[start..end].iter().collect::<String>()));
        for (bit, tag) in tags.iter().enumerate().rev() {
            if flags[start] & (1 << bit) != 0 {
                out.push_str(&format!("</{tag}>"));
            }
        }
        start = end;
    }
    Ok(out)
}
fn escape_text(text: &str) -> String {
    static BREAKS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let text = BREAKS
        .get_or_init(|| regex::Regex::new(r"(?i)<br\s*/?>").unwrap())
        .replace_all(text, "\n");
    crate::monitor::escape(&text).replace('\n', "<BR>")
}
