//! Inline MSXML datatypes. Type information belongs to the XML namespace and
//! the document generation, not to an application form or a cached node wrapper.
use super::*;
#[path = "xml_binary.rs"]
mod binary;
#[path = "xml_calendar.rs"]
mod calendar;

const NS: &str = "urn:schemas-microsoft-com:datatypes";
fn space(c: char) -> bool { matches!(c, ' ' | '\t' | '\r' | '\n') }

pub(super) fn display_text(tree: &Tree, id: NodeId) -> String {
    // Attribute text is trimmed independently of the parent's xml:space.
    // nodeValue, value and getAttribute still expose the literal string.
    if !tree.preserve && tree.kind(id) == 2 { return tree.text(id).trim_matches(space).into(); }
    if tree.preserve || !matches!(tree.kind(id), 1 | 3 | 9 | 11) { return tree.text(id); }
    let mut at = Some(id);
    while let Some(node) = at {
        if let Some(value) = tree.doc.attribute_ns(node, Some("http://www.w3.org/XML/1998/namespace"), "space") {
            if value == "preserve" { return tree.text(id); }
            break;
        }
        at = tree.doc.parent(node);
    }
    if tree.kind(id) == 3 { return tree.text(id).trim_matches(space).into(); }
    let mut parts = Vec::new();
    let mut pending = vec![(id, false)];
    while let Some((id, mut preserve)) = pending.pop() {
        match tree.kind(id) {
            3 | 4 => parts.push((tree.text(id), preserve || tree.cdata.contains(&id))),
            1 | 5 | 9 | 11 => {
                if let Some(value) = tree.doc.attribute_ns(id, Some("http://www.w3.org/XML/1998/namespace"), "space") { preserve = value == "preserve"; }
                for &child in tree.children(id).iter().rev() { pending.push((child, preserve)); }
            }
            _ => {}
        }
    }
    for (text, preserve) in &mut parts {
        if *preserve { break; }
        *text = text.trim_start_matches(space).into();
        if !text.is_empty() { break; }
    }
    for (text, preserve) in parts.iter_mut().rev() {
        // Empty CDATA stops leading trimming, but does not protect the
        // ordinary text preceding it from trailing trimming in MSXML.
        if text.is_empty() { continue; }
        if *preserve { break; }
        *text = text.trim_end_matches(space).into();
        if !text.is_empty() { break; }
    }
    parts.into_iter().map(|(text,_)| text).collect()
}
fn attribute(tree: &Tree, id: NodeId) -> Option<NodeId> {
    if tree.kind(id) != 1 { return None; }
    tree.doc.attribute_nodes(id).iter().copied().find(|a| {
        let (_, local, _, ns) = tree.name(*a);
        local == "dt" && ns == NS
    })
}
fn annotation(tree: &Tree, id: NodeId) -> Option<String> {
    attribute(tree, id).map(|a| tree.text(a)).filter(|s| !s.is_empty())
        .filter(|s| tree.untyped_values.get(&id) != Some(s))
        .or_else(||tree.schema_types.get(&id).cloned())
}
pub(super) fn known(name: &str) -> bool {
    matches!(name, "string" | "boolean" | "int" | "i1" | "i2" | "i4" | "ui1" | "ui2" | "ui4"
        | "r4" | "r8" | "float" | "number" | "fixed.14.4" | "date" | "datetime"
        | "datetime.tz" | "time" | "time.tz" | "bin.base64" | "bin.hex"
        | "uuid" | "char" | "uri" | "id" | "idref" | "idrefs" | "entity" | "entities"
        | "nmtoken" | "nmtokens" | "notation" | "enumeration")
}
pub(super) fn data_type(tree: &Tree, id: NodeId) -> Value {
    let Some(name) = annotation(tree, id) else { return Value::Null; };
    let lower = name.to_ascii_lowercase();
    string(if known(&lower) {
        match lower.as_str() { "datetime" => "dateTime", "datetime.tz" => "dateTime.tz", _ => &lower }
    } else if tree.legacy_datatypes { "" } else { "?user-defined?" })
}
fn integer(text: &str, min: i64, max: i64) -> Result<i64, Fault> {
    let digits = if min < 0 { text.strip_prefix(['+', '-']).unwrap_or(text) } else { text };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(error("Invalid XML integer"));
    }
    text.parse::<i64>().ok().filter(|n| (min..=max).contains(n))
        .ok_or_else(|| error("XML integer is out of range"))
}
fn real(text: &str, decimal: bool) -> Result<f64, Fault> {
    if !text.bytes().all(|b| b.is_ascii_digit() || if decimal { b"+-.".contains(&b) } else { b"+-.eE".contains(&b) }) {
        return Err(error("Invalid XML number"));
    }
    text.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| error("Invalid XML number"))
}
pub(super) fn check_lexical(name: &str, original: &str, legacy: bool) -> Result<(), Fault> {
    // A check must not allocate a KS hash-table entry per decoded byte.
    if name.eq_ignore_ascii_case("bin.hex") || name.eq_ignore_ascii_case("bin.base64") {
        let text = original.trim_matches(space);
        if text.is_empty() { return Ok(()); }
        return binary::decode(&name.to_ascii_lowercase(), text, legacy).map(drop);
    }
    lexical(name, original, legacy).map(drop)
}
fn lexical(name: &str, original: &str, legacy: bool) -> Result<Value, Fault> {
    let name = name.to_ascii_lowercase();
    let text = original.trim_matches(space);
    if !known(&name) {
        return if legacy { Err(error("Unknown XML datatype")) } else { Ok(string(original)) };
    }
    if text.is_empty() {
        return Ok(if matches!(name.as_str(), "string" | "number" | "uuid" | "uri") { string(original) } else { Value::Null });
    }
    Ok(match name.as_str() {
        "string" | "uri" => string(original),
        "id" | "idref" | "idrefs" | "entity" | "entities" | "nmtoken" | "nmtokens" | "notation" => {
            let xsd=match name.as_str(){"id"=>"ID","idref"=>"IDREF","idrefs"=>"IDREFS","entity"=>"NCName","entities"=>"IDREFS","nmtoken"=>"NMTOKEN","nmtokens"=>"NMTOKENS",_=>"QName"};
            super::super::schema::simple(xsd,text).map_err(error)?;string(original)
        }
        "enumeration" => string(original),
        "boolean" => Value::Bool(integer(text, 0, 1)? != 0),
        "int" | "i4" => Value::integer(integer(text, i32::MIN as i64, i32::MAX as i64)?),
        "i2" => Value::integer(integer(text, i16::MIN as i64, i16::MAX as i64)?),
        // kodweb does not expose VT_I1 or VT_CY to KS, but still validates them.
        "i1" => { integer(text, i8::MIN as i64, i8::MAX as i64)?; Value::Null }
        "ui1" => Value::integer(integer(text, 0, u8::MAX as i64)?),
        "ui2" => Value::integer(integer(text, 0, u16::MAX as i64)?),
        "ui4" => Value::integer(integer(text, 0, u32::MAX as i64)? as u32 as i32 as i64),
        "r4" => {
            let n = real(text, false)? as f32;
            if !n.is_finite() { return Err(error("XML single is out of range")); }
            Value::real(n as f64)
        }
        "r8" | "float" => Value::real(real(text, false)?),
        "number" => { real(text, true)?; string(original) }
        "fixed.14.4" => { currency(text)?; Value::Null }
        "uuid" => {
            if text.len() != 36 || !text.bytes().enumerate().all(|(i,b)| if matches!(i,8|13|18|23) { b == b'-' } else { b.is_ascii_hexdigit() }) {
                return Err(error("Invalid XML UUID"));
            }
            string(original)
        }
        "char" => {
            let mut units = text.encode_utf16();
            let code = units.next().ok_or_else(|| error("Empty XML character"))?;
            if units.next().is_some() { return Err(error("XML char must contain one UTF-16 unit")); }
            Value::integer(code as i64)
        }
        "date" | "datetime" | "datetime.tz" | "time" | "time.tz" =>
            Value::Date(calendar::parse(&name, text, legacy)?.handle()),
        "bin.hex" | "bin.base64" => ole_array::from_bytes(binary::decode(&name, text, legacy)?),
        // These require their own Automation representation. Rejecting one is
        // preferable to returning a string or an empty byte array as success.
        _ => return Err(error(format!("XML datatype {name} has no portable typed value yet"))),
    })
}
// VT_CY is a signed 64-bit integer scaled by 10,000. MSXML's lexical
// conversion requires exact representability, rather than binary floating
// point rounding. Commas are Automation grouping separators, not decimals.
fn currency(text: &str) -> Result<i64, Fault> {
    let text = text.trim_matches(space);
    let negative = text.starts_with('-');
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let mut magnitude = 0u64;
    let mut fraction = None;
    let mut digits = 0usize;
    for c in text.bytes() {
        match c {
            b',' if digits > 0 => {},
            b'.' if fraction.is_none() => fraction = Some(0usize),
            b'0'..=b'9' => {
                digits += 1;
                if fraction.is_some_and(|n| n >= 4) {
                    if c != b'0' { return Err(error("Currency has more than four fractional digits")); }
                } else {
                    magnitude = magnitude.checked_mul(10).and_then(|n| n.checked_add((c-b'0') as u64))
                        .ok_or_else(|| error("Currency is out of range"))?;
                }
                if let Some(n) = &mut fraction { *n += 1; }
            }
            _ => return Err(error("Invalid currency")),
        }
    }
    if digits == 0 { return Err(error("Invalid currency")); }
    for _ in fraction.unwrap_or(0).min(4)..4 {
        magnitude = magnitude.checked_mul(10).ok_or_else(|| error("Currency is out of range"))?;
    }
    let limit = i64::MAX as u64 + u64::from(negative);
    if magnitude > limit { return Err(error("Currency is out of range")); }
    Ok(if negative { (magnitude as i64).wrapping_neg() } else { magnitude as i64 })
}
pub(super) fn read(tree: &Tree, id: NodeId) -> Result<Value, Fault> {
    if tree.default_attributes.contains(&id) {return Ok(string(display_text(tree, id)));}
    let Some(name) = annotation(tree, id) else { return Ok(string(display_text(tree, id))); };
    if tree.legacy_datatypes {
        if let Some((_, date)) = tree.date_values.get(&id).filter(|(kind,_)| kind.eq_ignore_ascii_case(&name)) {
            return Ok(Value::Date(date.handle()));
        }
    }
    let text = if tree.legacy_datatypes { tree.text(id) } else { display_text(tree, id) };
    lexical(&name, &text, tree.legacy_datatypes)
}
pub(super) fn set_type(n: &Node, tree: &mut Tree, name: &str) -> Result<(), Fault> {
    if !matches!(tree.kind(n.id), 1 | 2) { return Err(error("This node has no datatype")); }
    let existing = attribute(tree, n.id);
    if name.is_empty() {
        if let Some(id) = existing { extra::detach_attribute(n, tree, id)?; }
        return Ok(());
    }
    if tree.kind(n.id) != 1 { return Err(error("Attribute datatype cannot be assigned")); }
    // MSXML3 validates now; MSXML6 defers until nodeTypedValue is requested.
    if tree.legacy_datatypes { check_lexical(name, &tree.text(n.id), true)?; }
    let expanded = if let Some(id) = existing { tree.name(id) } else {
        let mut at = Some(n.id);
        while let Some(id) = at {
            if let Some(uri) = tree.doc.namespace_nodes(id).iter().find_map(|ns| match tree.doc.kind(*ns) {
                Some(NodeKind::Namespace { prefix: "dt", uri }) => Some(uri), _ => None,
            }) {
                if uri != NS { return Err(error("The dt prefix is bound to another namespace")); }
                break;
            }
            at = tree.doc.parent(id);
        }
        ("dt:dt".into(), "dt".into(), "dt".into(), NS.into())
    };
    extra::put_attribute(tree, n.id, &expanded, name)?;
    tree.date_values.remove(&n.id);
    Ok(())
}
pub(super) fn validate_text(tree: &Tree, id: NodeId, text: &str) -> Result<(), Fault> {
    if tree.legacy_datatypes {
        if let Some(name) = annotation(tree, id).filter(|n| known(&n.to_ascii_lowercase())) {
            check_lexical(&name, text, true)?;
        }
    }
    Ok(())
}
pub(super) fn invalidate(tree: &mut Tree, id: NodeId) {
    if tree.date_values.is_empty() && tree.untyped_values.is_empty() { return; }
    let mut at = Some(id);
    while let Some(node) = at {
        if tree.kind(node) == 2 {
            let (_, local, _, ns) = tree.name(node);
            if local != "dt" || ns != NS { break; }
            if let Some(parent) = tree.doc.parent(node) { tree.untyped_values.remove(&parent); }
        }
        tree.date_values.remove(&node);
        at = tree.dtd.parents.get(&node).copied().or_else(|| tree.doc.parent(node));
    }
}
pub(super) fn written(tree: &mut Tree, id: NodeId) {
    if tree.legacy_datatypes {
        if let Some(name) = attribute(tree, id).map(|a| tree.text(a)).filter(|n| !known(&n.to_ascii_lowercase())) {
            tree.untyped_values.insert(id, name);
        }
    }
}
pub(super) fn validate_child_text(tree: &Tree, id: NodeId, text: &str) -> Result<(), Fault> {
    if !tree.legacy_datatypes { return Ok(()); }
    let mut at = tree.doc.parent(id);
    while let Some(parent) = at {
        if annotation(tree, parent).is_some() {
            let mut value = String::new();
            let mut pending = vec![parent];
            while let Some(child) = pending.pop() {
                if child == id { value.push_str(text); }
                else if matches!(tree.kind(child), 3 | 4) { value.push_str(&tree.text(child)); }
                else if matches!(tree.kind(child), 1 | 5 | 9 | 11) { pending.extend(tree.children(child).iter().rev().copied()); }
            }
            validate_text(tree, parent, &value)?;
        }
        at = tree.doc.parent(parent);
    }
    Ok(())
}
pub(super) fn write_value(tree: &Tree, id: NodeId, value: &Value, text: String, bytes: Option<&[u8]>, date_input: Option<crate::ks::date::Date>)
    -> Result<(String, Option<(String, crate::ks::date::Date)>), Fault>
{
    if bytes.is_none() && !matches!(value, Value::String(_)) {
        if let Some(name) = annotation(tree, id).map(|n| n.to_ascii_lowercase()).filter(|n| calendar::is_calendar(n)) {
            let date = calendar::from_variant(value, date_input)?;
            let text = calendar::format(&name, date);
            return Ok((text, tree.legacy_datatypes.then_some((name, date))));
        }
    }
    write_text(tree, id, value, text, bytes).map(|s| (s, None))
}
pub(super) fn write_text(tree: &Tree, id: NodeId, value: &Value, mut text: String, bytes: Option<&[u8]>) -> Result<String, Fault> {
    let Some(name) = annotation(tree, id) else { return bytes.map(ole_array::text).unwrap_or(Ok(text)); };
    let lower = name.to_ascii_lowercase();
    if !known(&lower) && !tree.legacy_datatypes && !matches!(value, Value::String(_)) {
        return Err(error("User-defined XML datatype requires a string"));
    }
    if matches!(lower.as_str(), "bin.hex" | "bin.base64") {
        if let Some(bytes) = bytes { return binary::encode(&lower, bytes); }
        if !matches!(value, Value::String(_)) { return Err(error("Binary XML value requires a byte array or a string")); }
    } else if let Some(bytes) = bytes {
        if !matches!(lower.as_str(), "string" | "uri") { return Err(error("Cannot convert a byte array to this XML datatype")); }
        text = ole_array::text(bytes)?;
    }
    if !matches!(value, Value::String(_)) {
        match lower.as_str() {
            "boolean" => text = if properties::boolean(value)? {"1"} else {"0"}.into(),
            "int" | "i1" | "i2" | "i4" | "ui1" | "ui2" | "ui4" | "r4" | "r8" | "float" | "fixed.14.4" => {
                if text.is_empty() { text = "0".into(); }
                if lower.starts_with("ui") && matches!(value, Value::Bool(true)) {
                    text = match lower.as_str() { "ui1" => u8::MAX as u64, "ui2" => u16::MAX as u64, _ => u32::MAX as u64 }.to_string();
                }
            }
            _ => {}
        }
    }
    if known(&lower) { check_lexical(&name, &text, tree.legacy_datatypes)?; }
    Ok(text)
}
