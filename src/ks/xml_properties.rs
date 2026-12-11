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
