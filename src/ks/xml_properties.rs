//! MSXML Automation names and document property conversions.
use super::*;

// IDispatch names are case-insensitive. The string argument passed to
// getProperty/setProperty is a separate, case-sensitive MSXML contract.
// Canonical calls take the match fast path without allocating a lowercase copy.
pub(super) fn dispatch_name(name: &str) -> &str {
    macro_rules! names {
        ($($known:literal),* $(,)?) => {
            match name {
                $($known => name,)*
                _ => [$($known),*].into_iter()
                    .find(|known| known.eq_ignore_ascii_case(name)).unwrap_or(name),
            }
        };
    }
    names!(
        "parseError",
        "schemas",
        "validateOnParse",
        "validateOnLoad",
        "getSchema",
        "targetNamespace",
        "async",
        "resolveExternals",
        "readyState",
        "preserveWhiteSpace",
        "loadXML",
        "load",
        "save",
        "validate",
        "setProperty",
        "getProperty",
        "add",
        "get",
        "remove",
        "namespaceURI",
        "hasFeature",
        "length",
        "nodeName",
        "tagName",
        "name",
        "baseName",
        "prefix",
        "nodeType",
        "nodeTypeString",
        "specified",
        "parsed",
        "definition",
        "dataType",
        "nodeTypedValue",
        "text",
        "value",
        "data",
        "target",
        "nodeValue",
        "xml",
        "ownerDocument",
        "parentNode",
        "firstChild",
        "lastChild",
        "previousSibling",
        "nextSibling",
        "childNodes",
        "attributes",
        "documentElement",
        "doctype",
        "entities",
        "notations",
        "publicId",
        "systemId",
        "notationName",
        "url",
        "implementation",
        "selectNodes",
        "selectSingleNode",
        "createElement",
        "createTextNode",
        "createComment",
        "createCDATASection",
        "appendChild",
        "insertBefore",
        "replaceChild",
        "removeChild",
        "getAttribute",
        "setAttribute",
        "removeAttribute",
        "cloneNode",
        "hasChildNodes",
        "item",
        "nextNode",
        "reset",
        "getNamedItem",
        "createNode",
        "createAttribute",
        "createProcessingInstruction",
        "createDocumentFragment",
        "getAttributeNode",
        "setAttributeNode",
        "removeAttributeNode",
        "setNamedItem",
        "removeNamedItem",
        "getQualifiedItem",
        "removeQualifiedItem",
        "appendData",
        "substringData",
        "insertData",
        "deleteData",
        "replaceData",
        "splitText",
        "normalize",
        "getElementsByTagName",
        "transformNode",
        "transformNodeToObject",
        "stylesheet",
        "createProcessor",
        "input",
        "output",
        "ownerTemplate",
        "startMode",
        "startModeURI",
        "transform",
        "addParameter",
        "setStartMode",
    )
}

pub(super) fn boolean(value: &Value) -> Result<bool, Fault> {
    match value {
        Value::Bool(v) => Ok(*v),
        Value::Number(Number::Integer(n)) => Ok(*n != 0),
        // The native KS Automation bridge passes a real as VT_EMPTY, even
        // when it is mathematically integral. It is not a KS truth test.
        Value::Number(Number::Real(_)) | Value::Null => Ok(false),
        Value::String(s) => {
            let s = s.borrow();
            if s.eq_ignore_ascii_case("true") {
                return Ok(true);
            }
            if s.eq_ignore_ascii_case("false") {
                return Ok(false);
            }
            // Automation numeric text in the measured Russian locale uses a
            // decimal comma. Whitespace is allowed around numbers, not words.
            let text = s.trim();
            if text.is_empty()
                || !text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b"+-,eE".contains(&b))
            {
                return Err(dom::error("Automation boolean conversion failed"));
            }
            text.replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(|n| n != 0.0)
                .ok_or_else(|| dom::error("Automation boolean conversion failed"))
        }
        Value::Date(d) => Ok(d.borrow().ole() != 0.0),
        Value::Xml(_) | Value::HashedData(_) => {
            Err(dom::error("Automation boolean conversion failed"))
        }
        // Plain KS objects/arrays have no Automation representation.
        _ => Ok(false),
    }
}

pub(super) fn text(value: &Value) -> Result<String, Fault> {
    match value {
        Value::String(s) => Ok(s.to_string()),
        Value::Number(Number::Integer(_)) | Value::Bool(_) => Ok(value.text()),
        Value::Xml(_) | Value::HashedData(_) => {
            Err(dom::error("Automation string conversion failed"))
        }
        _ => Ok(String::new()),
    }
}

// Node values pass through the native Automation VARIANT conversion, not the
// KS string conversion. In particular VARIANT_BOOL is -1/0, and a KS real or
// ordinary object is supplied as an empty Automation value by kodweb.
#[path = "xml_codepage.rs"]
mod codepage;
pub(super) fn ks_text(text: String) -> String {
    // XML retains Unicode. The native Automation bridge exposes BSTR values
    // as KS strings in the legacy code page, replacing unmappable characters.
    // Narrow only at the property boundary, never the stored XML tree.
    if !encoding_rs::WINDOWS_1251.encode(&text).2 { return text; }
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        let mut buffer = [0; 4];
        if encoding_rs::WINDOWS_1251.encode(ch.encode_utf8(&mut buffer)).2 {
            let mut units = [0; 2];
            for unit in ch.encode_utf16(&mut units) { result.push(codepage::best_fit(*unit)); }
        } else { result.push(ch); }
    }
    result
}
pub(super) fn node_text(value: &Value, variant: bool) -> Result<String, Fault> {
    match value {
        Value::OleArray(array) => ole_array::text(&ole_array::bytes(array)?),
        Value::String(s) => Ok(s.to_string()),
        Value::Number(Number::Integer(_)) => Ok(value.text()),
        Value::Bool(v) => Ok(if *v { "-1" } else { "0" }.into()),
        Value::Date(d) => {
            let d = d.borrow();
            d.check_calendar().map_err(dom::error)?;
            let [year, month, day, hour, minute, second, _] = d.parts();
            let mut s = if variant {format!("{}/{day}/{year}", month + 1)} else {format!("{day:02}.{:02}.{year:04}", month + 1)};
            if hour != 0 || minute != 0 || second != 0 {
                if variant {
                    s.push_str(&format!(" {}:{minute:02}:{second:02} {}", if hour % 12 == 0 {12} else {hour % 12}, if hour < 12 {"AM"} else {"PM"}));
                } else { s.push_str(&format!(" {hour}:{minute:02}:{second:02}")); }
            }
            Ok(s)
        }
        Value::Xml(_) | Value::HashedData(_) => Err(dom::error("Automation node value conversion failed")),
        _ => Ok(String::new()),
    }
}

// SelectionNamespaces is an attribute list, not a complete XML document.
// Empty namespace URIs are accepted by MSXML but do not bind an XPath prefix.
pub(super) fn namespaces(text: &str) -> Result<Vec<(String, String)>, Fault> {
    let mut rest = text;
    let mut seen = std::collections::HashSet::new();
    let mut bindings = Vec::new();
    loop {
        crate::execution::check()?;
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if rest.is_empty() {
            return Ok(bindings);
        }
        let end = rest
            .find(|c: char| c == '=' || c.is_ascii_whitespace())
            .ok_or_else(|| dom::error("Invalid SelectionNamespaces"))?;
        let name = &rest[..end];
        let prefix = if name == "xmlns" {
            ""
        } else {
            name.strip_prefix("xmlns:")
                .filter(|p| !p.is_empty())
                .ok_or_else(|| dom::error("Namespace declaration expected"))?
        };
        if !seen.insert(prefix.to_owned()) {
            return Err(dom::error("Duplicate namespace declaration"));
        }
        rest = rest[end..].trim_start_matches(|c: char| c.is_ascii_whitespace());
        rest = rest
            .strip_prefix('=')
            .ok_or_else(|| dom::error("Namespace value expected"))?
            .trim_start_matches(|c: char| c.is_ascii_whitespace());
        let quote = rest
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"'))
            .ok_or_else(|| dom::error("Quoted namespace value expected"))?;
        let end = rest[1..]
            .find(quote)
            .map(|at| at + 2)
            .ok_or_else(|| dom::error("Unterminated namespace value"))?;
        let doc = parse(&format!("<n v={}/>", &rest[..end])).map_err(dom::error)?;
        let uri = doc
            .attribute(doc.root_element().unwrap(), "v")
            .unwrap_or_default();
        if !uri.is_empty() {
            bindings.push((prefix.to_owned(), uri.to_owned()));
        }
        rest = &rest[end..];
        if rest
            .chars()
            .next()
            .is_some_and(|c| !c.is_ascii_whitespace())
        {
            return Err(dom::error("Namespace declarations must be separated"));
        }
    }
}
