//! Portable SAX automation objects used by the unmodified mp_xml library.
//! Parser inputs obey the DOM's XML limits and file policy. No COM activation
//! or external entity resolution takes place here.
use super::*;
use oxml::NodeKind;

pub(in crate::ks::runtime) enum Object {
    Reader(Reader),
    Writer(Writer),
    Attributes(Vec<Attribute>),
}
#[derive(Clone)]
pub(in crate::ks::runtime) struct Attribute {
    uri: String,
    local: String,
    name: String,
    kind: String,
    value: String,
}
#[derive(Default)]
pub(in crate::ks::runtime) struct Reader {
    handler: Option<Handle>,
    base: String,
    secure_base: String,
}
struct Frame {
    name: String,
    text: bool,
    indented: bool,
    node: Option<dom::Node>,
}
pub(in crate::ks::runtime) struct Writer {
    indent: bool,
    omit: bool,
    encoding: String,
    version: String,
    standalone: bool,
    bom: bool,
    disable_escaping: bool,
    output: String,
    target: Option<Handle>,
    stack: Vec<Frame>,
    pending_tag: bool,
    text: String,
}
impl Default for Writer {
    fn default() -> Self {
        Self {
            indent: false,
            omit: false,
            encoding: "UTF-16".into(),
            version: "1.0".into(),
            standalone: false,
            bom: true,
            disable_escaping: false,
            output: String::new(),
            target: None,
            stack: Vec::new(),
            pending_tag: false,
            text: String::new(),
        }
    }
}
fn string(s: impl Into<String>) -> Value {
    Value::String(s.into().into())
}
fn invalid(message: impl std::fmt::Display) -> Fault {
    dom::error(message)
}
pub(super) fn construct(id: &str) -> Option<Object> {
    let id = id
        .strip_suffix(".6.0")
        .or_else(|| id.strip_suffix(".4.0"))
        .or_else(|| id.strip_suffix(".3.0"))
        .unwrap_or(id);
    Some(match id {
        "msxml2.saxxmlreader" => Object::Reader(Reader::default()),
        "msxml2.mxxmlwriter" => Object::Writer(Writer::default()),
        "msxml2.saxattributes" => Object::Attributes(Vec::new()),
        _ => return None,
    })
}
pub(super) fn is_object(h: &Handle) -> bool {
    matches!(&*h.borrow(), XmlObject::Sax(_))
}

pub(super) fn member(h: &Handle, key: &str) -> Result<Value, Fault> {
    let mut object = h.borrow_mut();
    match &mut *object {
        XmlObject::Sax(Object::Writer(w)) => Ok(match key {
            "indent" => Value::Bool(w.indent),
            "omitXMLDeclaration" => Value::Bool(w.omit),
            "encoding" => string(w.encoding.clone()),
            "version" => string(w.version.clone()),
            "standalone" => Value::Bool(w.standalone),
            "byteOrderMark" => Value::Bool(w.bom),
            "disableOutputEscaping" => Value::Bool(w.disable_escaping),
            "output" => {
                w.flush()?;
                w.target
                    .as_ref()
                    .map(|h| Value::Xml(h.clone()))
                    .unwrap_or_else(|| string(w.output.clone()))
            }
            _ => {
                return Err(invalid(format!(
                    "MXXMLWriter property {key} is unavailable"
                )))
            }
        }),
        XmlObject::Sax(Object::Reader(r)) => Ok(match key {
            "baseURL" => string(r.base.clone()),
            "secureBaseURL" => string(r.secure_base.clone()),
            "contentHandler" => r
                .handler
                .as_ref()
                .map(|h| Value::Xml(h.clone()))
                .unwrap_or(Value::Null),
            _ => {
                return Err(invalid(format!(
                    "SAXXMLReader property {key} is unavailable"
                )))
            }
        }),
        // IVBSAXAttributes.length is an out parameter in the native KS bridge.
        XmlObject::Sax(Object::Attributes(_)) if key == "length" => Ok(Value::Null),
        _ => Err(invalid(format!("SAX property {key} is unavailable"))),
    }
}
pub(super) fn set(h: &Handle, key: &str, value: Value) -> Result<(), Fault> {
    // Resolve referenced interfaces before taking the destination lock.
    let target = if matches!(key, "output" | "contentHandler") {
        match &value {
            Value::Xml(other) if !Arc::ptr_eq(h, other) => {
                let other = document_view(other).unwrap_or_else(|| other.clone());
                let valid = match &*other.borrow() {
                    XmlObject::Document(_) => key == "output",
                    XmlObject::Sax(Object::Writer(_)) => key == "contentHandler",
                    _ => false,
                };
                if !valid {
                    return Err(invalid("Incompatible SAX output/handler interface"));
                }
                Some(other)
            }
            Value::Null => None,
            Value::String(s) if key == "output" && s.borrow().is_empty() => None,
            _ => {
                return Err(invalid(
                    "SAX output requires an empty string or XML DOM; handler requires a writer",
                ))
            }
        }
    } else {
        None
    };
    let mut object = h.borrow_mut();
    match &mut *object {
        XmlObject::Sax(Object::Writer(w)) => match key {
            "indent" => w.indent = value.truth(),
            "omitXMLDeclaration" => w.omit = value.truth(),
            "standalone" => w.standalone = value.truth(),
            "byteOrderMark" => w.bom = value.truth(),
            "disableOutputEscaping" => w.disable_escaping = value.truth(),
            "version" => w.version = value.text(),
            "encoding" => {
                let encoding = value.text();
                if encoding_rs::Encoding::for_label(encoding.as_bytes()).is_none() {
                    return Err(invalid("Unknown writer encoding"));
                }
                w.encoding = encoding;
            }
            "output" => {
                w.target = target;
                w.output.clear();
                w.stack.clear();
                w.text.clear();
                w.pending_tag = false;
            }
            _ => {
                return Err(invalid(format!(
                    "MXXMLWriter property {key} is unavailable"
                )))
            }
        },
        XmlObject::Sax(Object::Reader(r)) => match key {
            "contentHandler" => r.handler = target,
            "baseURL" => r.base = value.text(),
            "secureBaseURL" => r.secure_base = value.text(),
            _ => {
                return Err(invalid(format!(
                    "SAXXMLReader property {key} is unavailable"
                )))
            }
        },
        _ => return Err(invalid("SAX properties are read-only")),
    }
    Ok(())
}
fn escape(text: &str, attr: bool, disable: bool, out: &mut String) {
    // Collapse CRLF pairs before serializing, including direct characters()
    // calls. Attribute line breaks use character references; text uses CRLF.
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
        }
        match c {
            '\r' | '\n' => out.push_str(if attr { "&#xA;" } else { "\r\n" }),
            '&' if !disable => out.push_str("&amp;"),
            '<' if !disable => out.push_str("&lt;"),
            '>' if !disable => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}
impl Writer {
    fn close_tag(&mut self) {
        if self.pending_tag {
            self.output.push('>');
            self.pending_tag = false;
        }
    }
    fn newline(&mut self, depth: usize) {
        if !self.output.ends_with("\r\n") {
            self.output.push_str("\r\n");
        }
        for _ in 0..depth {
            self.output.push('\t');
        }
    }
    fn before_child(&mut self) {
        self.close_tag();
        if self.indent && self.stack.last().is_some_and(|f| !f.text) {
            self.stack.last_mut().unwrap().indented = true;
            self.newline(self.stack.len());
        }
    }
    fn document(&self) -> Result<dom::Node, Fault> {
        if let Some(target) = &self.target {
            dom::check_writable(target)?;
        }
        self.target
            .as_ref()
            .and_then(dom::context)
            .ok_or_else(|| invalid("Writer output document unavailable"))
    }
    fn parent(&self) -> Result<dom::Node, Fault> {
        self.stack
            .last()
            .and_then(|f| f.node.clone())
            .map(Ok)
            .unwrap_or_else(|| self.document())
    }
    fn flush_text(&mut self, even_empty: bool) -> Result<(), Fault> {
        if self.target.is_some() && (!self.text.is_empty() || even_empty) {
            let _guard = dom::read_guard();
            let child = dom::call(
                &self.document()?,
                "createTextNode",
                &[string(std::mem::take(&mut self.text))],
            )?;
            dom::call(&self.parent()?, "appendChild", &[child])?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<(), Fault> {
        self.close_tag();
        self.flush_text(false)
    }
    fn start_document(&mut self) -> Result<(), Fault> {
        if let Some(target) = &self.target {
            let _guard = dom::read_guard();
            dom::check_writable(target)?;
            let mut object = target.borrow_mut();
            let XmlObject::Document(d) = &mut *object else {
                unreachable!()
            };
            d.tree = dom::tree_handle(dom::Tree::new(oxml::Document::empty(), "", d.preserve));
            d.parse_error = ParseError::default();
        } else if !self.omit {
            self.output.push_str("<?xml version=\"");
            self.output.push_str(&self.version);
            self.output.push('"');
            if self.encoding.eq_ignore_ascii_case("UTF-16") {
                self.output.push_str(" encoding=\"UTF-16\"");
            }
            self.output.push_str(if self.standalone {
                " standalone=\"yes\"?>\r\n"
            } else {
                " standalone=\"no\"?>\r\n"
            });
        }
        Ok(())
    }
    fn start(&mut self, uri: &str, name: &str, attrs: &[Attribute]) -> Result<(), Fault> {
        self.flush_text(false)?;
        let node = if self.target.is_some() {
            let _guard = dom::read_guard();
            let document = self.document()?;
            let child = dom::call(
                &document,
                "createNode",
                &[Value::numeric(1.0), string(name), string(uri)],
            )?;
            let Value::Xml(handle) = &child else {
                unreachable!()
            };
            let n = dom::context(handle).unwrap();
            // Namespace declarations must be attached before prefixed attributes.
            for a in attrs
                .iter()
                .filter(|a| a.name == "xmlns" || a.name.starts_with("xmlns:"))
            {
                dom::call(
                    &n,
                    "setAttribute",
                    &[string(a.name.clone()), string(a.value.clone())],
                )?;
            }
            for a in attrs
                .iter()
                .filter(|a| a.name != "xmlns" && !a.name.starts_with("xmlns:"))
            {
                let attr = dom::call(
                    &document,
                    "createNode",
                    &[
                        Value::numeric(2.0),
                        string(a.name.clone()),
                        string(a.uri.clone()),
                    ],
                )?;
                let Value::Xml(h) = &attr else { unreachable!() };
                dom::set(
                    &dom::context(h).unwrap(),
                    "nodeValue",
                    &string(a.value.clone()),
                )?;
                dom::call(&n, "setAttributeNode", &[attr])?;
            }
            dom::call(&self.parent()?, "appendChild", &[child])?;
            Some(n)
        } else {
            self.before_child();
            self.output.push('<');
            self.output.push_str(name);
            for a in attrs {
                self.output.push(' ');
                self.output.push_str(&a.name);
                self.output.push_str("=\"");
                escape(&a.value, true, false, &mut self.output);
                self.output.push('"');
            }
            self.pending_tag = true;
            None
        };
        self.stack.push(Frame {
            name: name.into(),
            text: false,
            indented: false,
            node,
        });
        Ok(())
    }
    fn end(&mut self) -> Result<(), Fault> {
        if self.stack.is_empty() {
            return Err(invalid("SAX endElement without startElement"));
        }
        // A DOM writer flushes an empty text run too, producing <r></r>.
        self.flush_text(true)?;
        let f = self.stack.pop().unwrap();
        if self.target.is_none() {
            if self.pending_tag {
                self.output.push_str("/>");
                self.pending_tag = false;
            } else {
                if f.indented {
                    self.newline(self.stack.len());
                }
                self.output.push_str("</");
                self.output.push_str(&f.name);
                self.output.push('>');
            }
        }
        Ok(())
    }
    fn characters(&mut self, text: &str) {
        if self.target.is_some() {
            self.text.push_str(text);
        } else {
            self.close_tag();
            escape(text, false, self.disable_escaping, &mut self.output);
        }
        if let Some(f) = self.stack.last_mut() {
            f.text = true;
        }
    }
    fn pi(&mut self, name: &str, value: &str) -> Result<(), Fault> {
        self.flush_text(false)?;
        if self.target.is_some() {
            let _guard = dom::read_guard();
            let pi = dom::call(
                &self.document()?,
                "createProcessingInstruction",
                &[string(name), string(value)],
            )?;
            dom::call(&self.parent()?, "appendChild", &[pi])?;
        } else {
            self.before_child();
            self.output.push_str("<?");
            self.output.push_str(name);
            if !value.is_empty() {
                self.output.push(' ');
                self.output.push_str(value);
            }
            self.output.push_str("?>");
            if self.indent || self.stack.is_empty() {
                self.output.push_str("\r\n");
                if let Some(f) = self.stack.last_mut() {
                    f.indented = true;
                }
            }
        }
        Ok(())
    }
}
fn attributes(value: &Value) -> Result<Vec<Attribute>, Fault> {
    if let Value::Xml(h) = value {
        if let XmlObject::Sax(Object::Attributes(attrs)) = &*h.borrow() {
            return Ok(attrs.clone());
        }
    }
    Err(invalid("SAXAttributes expected"))
}
fn index(v: &Value, len: usize) -> Result<usize, Fault> {
    let n = v.number().map_err(invalid)?;
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n < len as f64 {
        Ok(n as usize)
    } else {
        Err(invalid("SAX attribute index is out of range"))
    }
}
fn attribute(v: &[Value]) -> Attribute {
    Attribute {
        uri: v[0].text(),
        local: v[1].text(),
        name: v[2].text(),
        kind: v[3].text(),
        value: v[4].text(),
    }
}
fn attributes_call(attrs: &mut Vec<Attribute>, method: &str, v: &[Value]) -> Result<Value, Fault> {
    match (method, v) {
        ("clear", []) => attrs.clear(),
        ("addAttribute", [_, _, _, _, _]) => attrs.push(attribute(v)),
        ("setAttribute", [i, _, _, _, _, _]) => {
            let i = index(i, attrs.len())?;
            attrs[i] = attribute(&v[1..]);
        }
        ("removeAttribute", [i]) => {
            let i = index(i, attrs.len())?;
            attrs.remove(i);
        }
        ("getQName" | "getURI" | "getLocalName" | "getType" | "getValue", [i]) => {
            let a = &attrs[index(i, attrs.len())?];
            return Ok(string(
                match method {
                    "getQName" => &a.name,
                    "getURI" => &a.uri,
                    "getLocalName" => &a.local,
                    "getType" => &a.kind,
                    _ => &a.value,
                }
                .clone(),
            ));
        }
        ("setQName" | "setURI" | "setLocalName" | "setType" | "setValue", [i, value]) => {
            let i = index(i, attrs.len())?;
            let a = &mut attrs[i];
            *match method {
                "setQName" => &mut a.name,
                "setURI" => &mut a.uri,
                "setLocalName" => &mut a.local,
                "setType" => &mut a.kind,
                _ => &mut a.value,
            } = value.text();
        }
        ("getIndexFromQName" | "getValueFromQName" | "getTypeFromQName", [name]) => {
            let a = attrs
                .iter()
                .find(|a| a.name == name.text())
                .ok_or_else(|| invalid("SAX attribute not found"))?;
            return Ok(match method {
                "getIndexFromQName" => Value::Null,
                "getValueFromQName" => string(a.value.clone()),
                _ => string(a.kind.clone()),
            });
        }
        ("getIndexFromName" | "getValueFromName" | "getTypeFromName", [uri, local]) => {
            let a = attrs
                .iter()
                .find(|a| a.uri == uri.text() && a.local == local.text())
                .ok_or_else(|| invalid("SAX attribute not found"))?;
            return Ok(match method {
                "getIndexFromName" => Value::Null,
                "getValueFromName" => string(a.value.clone()),
                _ => string(a.kind.clone()),
            });
        }
        _ => {
            return Err(Fault::api(
                7010,
                format!("SAXAttributes: unknown method or arguments {method}"),
            ))
        }
    }
    Ok(Value::Null)
}
fn parse_input(
    runtime: &Runtime<'_>,
    value: &Value,
    url: bool,
    base: &str,
) -> Result<dom::Tree, Fault> {
    if url {
        let name = xslt::local_name(&value.text())?;
        let name = std::path::PathBuf::from(name.replace('\\', "/"));
        let path = if name.is_absolute() || base.is_empty() {
            name
        } else {
            let base = xslt::local_name(base)?.replace('\\', "/");
            let path = std::path::Path::new(&base);
            if base.ends_with('/') {
                path.join(name)
            } else {
                path.parent()
                    .unwrap_or_else(|| std::path::Path::new(""))
                    .join(name)
            }
        };
        return dom::Tree::parse(&runtime.xml_file_text(&path.to_string_lossy())?, true)
            .map_err(invalid);
    }
    match value {
        Value::String(s) => dom::Tree::parse(&s.borrow(), true).map_err(invalid),
        Value::Xml(h) => {
            let _guard = dom::read_guard();
            let n = dom::context(h).ok_or_else(|| invalid("SAX parse requires XML text or DOM"))?;
            let tree = n.tree.borrow();
            if n.id != tree.doc.root() {
                return Err(invalid("SAX parse requires a document"));
            }
            Ok(tree.clone())
        }
        _ => Err(invalid("SAX parse requires XML text or DOM")),
    }
}
fn emit(tree: &dom::Tree, writer: &Handle) -> Result<(), Fault> {
    let mut object = writer.borrow_mut();
    let XmlObject::Sax(Object::Writer(w)) = &mut *object else {
        return Err(invalid("SAX writer unavailable"));
    };
    w.start_document()?;
    let mut todo = vec![(tree.doc.root(), false)];
    while let Some((id, end)) = todo.pop() {
        crate::execution::check()?;
        if end {
            w.end()?;
            continue;
        }
        match tree.doc.kind(id) {
            Some(NodeKind::Root) => {}
            Some(NodeKind::Element { .. }) => {
                let name = tree.name(id);
                let attrs = tree
                    .ids(&dom::Selection::Attributes(id))
                    .iter()
                    .map(|&i| {
                        let n = tree.name(i);
                        Attribute {
                            uri: n.3,
                            local: n.1,
                            name: n.0,
                            kind: "CDATA".into(),
                            value: tree.doc.text(i),
                        }
                    })
                    .collect::<Vec<_>>();
                w.start(&name.3, &name.0, &attrs)?;
                todo.push((id, true));
            }
            Some(NodeKind::Text(text)) => {
                w.characters(text);
                continue;
            }
            Some(NodeKind::ProcessingInstruction { target, data }) if tree.name(id).0 != "xml" => {
                w.pi(target, data)?;
                continue;
            }
            _ => continue, // Lexical handler is not attached: comments are not content events.
        }
        todo.extend(tree.doc.children(id).iter().rev().map(|&id| (id, false)));
    }
    w.flush()
}
pub(super) fn call(
    runtime: &mut Runtime<'_>,
    h: Handle,
    method: &str,
    v: &[Value],
) -> Result<Value, Fault> {
    if matches!(method, "parse" | "parseURL")
        && matches!(&*h.borrow(), XmlObject::Sax(Object::Reader(_)))
    {
        let [value] = v else {
            return Err(invalid("SAX parse expects one input"));
        };
        let (handler, base) = {
            let o = h.borrow();
            let XmlObject::Sax(Object::Reader(r)) = &*o else {
                unreachable!()
            };
            (r.handler.clone(), r.base.clone())
        };
        // Release reader/DOM locks before parsing or emitting to another DOM.
        let same_document = if let (Some(writer), Value::Xml(input)) = (&handler, value) {
            let target = {
                let object = writer.borrow();
                if let XmlObject::Sax(Object::Writer(w)) = &*object {
                    w.target.clone()
                } else {
                    None
                }
            };
            let input = document_view(input).unwrap_or_else(|| input.clone());
            target.is_some_and(|target| Arc::ptr_eq(&target, &input))
        } else {
            false
        };
        // Native startDocument clears a DOM output before reading the input;
        // using that same DOM as input therefore emits an empty document.
        let tree = if same_document {
            dom::Tree::new(oxml::Document::empty(), "", true)
        } else {
            parse_input(runtime, value, method == "parseURL", &base)?
        };
        if let Some(handler) = handler {
            emit(&tree, &handler)?;
        }
        return Ok(Value::Null);
    }
    let attrs = if method == "startElement" && v.len() == 4 {
        Some(attributes(&v[3])?)
    } else if method == "setAttributes" && v.len() == 1 {
        Some(attributes(&v[0])?)
    } else {
        None
    };
    let mut object = h.borrow_mut();
    match &mut *object {
        XmlObject::Sax(Object::Attributes(a)) => {
            if let Some(attrs) = attrs {
                if method == "setAttributes" {
                    a.clear();
                }
                a.extend(attrs);
                Ok(Value::Null)
            } else {
                attributes_call(a, method, v)
            }
        }
        XmlObject::Sax(Object::Writer(w)) => {
            match (method, v) {
                ("startDocument", []) => w.start_document()?,
                ("flush", []) if w.target.is_some() => {
                    return Err(invalid("MXXMLWriter.flush is unavailable for DOM output"))
                }
                ("endDocument" | "flush", []) => w.flush()?,
                ("startElement", [uri, _, name, _]) => {
                    w.start(&uri.text(), &name.text(), attrs.as_ref().unwrap())?
                }
                ("endElement", [_, _, _]) => w.end()?,
                ("characters" | "ignorableWhitespace", [text]) => w.characters(&text.text()),
                ("processingInstruction", [name, value]) => w.pi(&name.text(), &value.text())?,
                ("startPrefixMapping", [_, _])
                | ("endPrefixMapping", [_])
                | ("skippedEntity", [_]) => {}
                _ => {
                    return Err(Fault::api(
                        7010,
                        format!("MXXMLWriter: unknown method or arguments {method}"),
                    ))
                }
            }
            Ok(Value::Null)
        }
        XmlObject::Sax(Object::Reader(_)) => match (method, v) {
            ("getFeature", [name]) => Ok(Value::Bool(match name.text().as_str() {
                "http://xml.org/sax/features/namespaces"
                | "http://xml.org/sax/features/namespace-prefixes" => true,
                "http://xml.org/sax/features/external-general-entities"
                | "http://xml.org/sax/features/external-parameter-entities" => false,
                _ => return Err(invalid("Unsupported SAX feature")),
            })),
            _ => Err(invalid(format!(
                "SAXXMLReader: unsupported method or arguments {method}"
            ))),
        },
        _ => unreachable!(),
    }
}
