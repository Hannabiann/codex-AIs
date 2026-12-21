//! Form definitions are read from area 1002 in the active database. Nothing here
//! embeds court-specific record IDs, field names or document contents.
use super::{
    format_dom::{self, Piece, Rendered},
    Fault, Object, Runtime, Value,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::OnceLock};
pub(super) fn is_empty_html(html: &str) -> bool {
    static CONTENT: OnceLock<regex::Regex> = OnceLock::new();
    static TAGS: OnceLock<regex::Regex> = OnceLock::new();
    if CONTENT
        .get_or_init(|| regex::Regex::new(r"(?i)<(?:img|li|table)\b").unwrap())
        .is_match(html)
    {
        return false;
    }
    TAGS.get_or_init(|| regex::Regex::new(r"(?s)<[^>]*>").unwrap())
        .replace_all(html, "")
        .replace("&nbsp;", " ")
        .trim()
        .is_empty()
}
#[derive(Debug, Clone)]
pub(super) struct Tab {
    pub oid: u32,
    pub scope: u32,
    pub attr: u16,
    pub kind: String,
    pub name: String,
    pub source: String,
    pub format: u16,
    newline: bool,
    pub form: Object,
    pub field: RefCell<Option<Value>>,
}
pub(super) fn generated_tab(doc: &Object, args: &[Value]) -> Option<Rc<Tab>> {
    let [Value::Number(n), _, Value::Number(kind)] = args else {
        return None;
    };
    let attr = u16::try_from(n.integer()?).ok()?;
    if attr < 0xf000 || kind.integer() != Some(4) {
        return None;
    }
    match doc.borrow().get(&format!("\0holder:{attr}")) {
        Some(Value::FormTab(tab)) => Some(tab.clone()),
        _ => None,
    }
}
#[derive(Debug, Default)]
pub(super) struct RichText {
    pub(super) attr: u16,
    pub(super) parts: Vec<Object>,
    pub report: bool,
    pub shared: Option<Object>,
}
impl RichText {
    pub fn share(&mut self) -> Object {
        self.shared
            .get_or_insert_with(|| {
                let length = self.parts.len();
                let mut map: HashMap<String, Value> = std::mem::take(&mut self.parts)
                    .into_iter()
                    .enumerate()
                    .map(|(i, p)| (i.to_string(), Value::Object(p)))
                    .collect();
                map.insert("\0attr".into(), Value::integer(self.attr as i64));
                map.insert("length".into(), Value::integer(length as i64));
                Rc::new(RefCell::new(map))
            })
            .clone()
    }
    pub fn local_parts(&self) -> Vec<Object> {
        self.shared
            .clone()
            .into_iter()
            .chain(self.parts.iter().cloned())
            .collect()
    }
    pub fn len(&self) -> Result<usize, Fault> {
        if let Some(o) = &self.shared {
            super::shared_graph::refresh(o)?;
            Ok(o.borrow()
                .get("length")
                .map(Value::number)
                .transpose()?
                .unwrap_or(0.0) as usize)
        } else {
            Ok(self.parts.len())
        }
    }
    pub fn at(&self, index: usize) -> Result<Option<Object>, Fault> {
        if let Some(o) = &self.shared {
            super::shared_graph::refresh(o)?;
            Ok(match o.borrow().get(&index.to_string()) {
                Some(Value::Object(p)) => Some(p.clone()),
                _ => None,
            })
        } else {
            Ok(self.parts.get(index).cloned())
        }
    }
    pub fn parts(&self) -> Result<Vec<Object>, Fault> {
        if let Some(o) = &self.shared {
            super::shared_graph::refresh(o)?;
            let p = o.borrow();
            let n = p
                .get("length")
                .map(Value::number)
                .transpose()?
                .unwrap_or(0.0) as usize;
            Ok((0..n)
                .filter_map(|i| match p.get(&i.to_string()) {
                    Some(Value::Object(p)) => Some(p.clone()),
                    _ => None,
                })
                .collect())
        } else {
            Ok(self.parts.clone())
        }
    }
    pub fn push(field: &Rc<RefCell<Self>>, part: Object) -> Result<(), Fault> {
        let shared = field.borrow().shared.clone();
        if let Some(o) = &shared {
            let change = super::shared_graph::Mutation::begin(Some(o), None)?;
            {
                let mut p = o.borrow_mut();
                let n = p
                    .get("length")
                    .map(Value::number)
                    .transpose()?
                    .unwrap_or(0.0) as usize;
                p.insert(n.to_string(), Value::Object(part));
                p.insert("length".into(), Value::integer(n as i64 + 1));
            }
            change.finish(Ok(()))
        } else {
            field.borrow_mut().parts.push(part);
            Ok(())
        }
    }
}
#[derive(Debug)]
enum Part {
    Paragraph(u16),
    Font(Option<u32>),
    Text(String),
    Field(String),
    Optional(Vec<Part>),
    List(u16),
    AutoList(u16, u16, Option<u16>),
    ScriptList(String, Option<u16>),
    Group(u16),
}

fn template(source: &str, sql_annotation: bool) -> Result<Vec<Part>, Fault> {
    fn whitespace(s: &str, at: &mut usize) {
        while *at < s.len() && s[*at..].chars().next().unwrap().is_whitespace() {
            *at += s[*at..].chars().next().unwrap().len_utf8();
        }
    }
    fn field(s: &str, at: &mut usize) -> Result<String, Fault> {
        whitespace(s, at);
        if !s[*at..].starts_with('%') {
            return Err("Form command requires %attribute".into());
        }
        *at += 1;
        let name = s[*at..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect::<String>();
        *at += name.len();
        if s[*at..].starts_with('(') {
            *at += 1;
            while *at < s.len() {
                let c = s[*at..].chars().next().unwrap();
                if matches!(c, '\n' | '%' | '<' | '>') {
                    break;
                }
                *at += c.len_utf8();
                if c == ')' {
                    while s[*at..].starts_with(')') {
                        *at += 1;
                    }
                    break;
                }
            }
        }
        Ok(name)
    }
    fn parts(
        s: &str,
        at: &mut usize,
        depth: usize,
        sql_annotation: bool,
    ) -> Result<(Vec<Part>, bool), Fault> {
        if depth > 32 {
            return Err("Form template nesting limit".into());
        }
        let mut out = Vec::new();
        while *at < s.len() {
            let tail = &s[*at..];
            let c = tail.chars().next().unwrap();
            match c {
                // Internal boundary inserted only into template source at
                // offsets read from the text field's paragraph table.
                '\u{fdd1}' => {
                    *at += c.len_utf8();
                    let code = s[*at..].get(..8).ok_or("Truncated font attributes")?;
                    out.push(Part::Font(Some(
                        u32::from_str_radix(code, 16).map_err(|_| "Invalid font style")?,
                    )));
                    *at += 8;
                }
                '\u{fdd2}' => {
                    *at += c.len_utf8();
                    out.push(Part::Font(None));
                }
                '\u{fdd0}' => {
                    let rest = tail.trim_start_matches('\u{fdd0}');
                    let code = rest.get(..4).ok_or("Truncated paragraph format")?;
                    out.push(Part::Paragraph(
                        u16::from_str_radix(code, 16).map_err(|_| "Invalid paragraph format")?,
                    ));
                    *at += tail.len() - rest.len() + 4;
                }
                '>' => {
                    *at += 1;
                    return Ok((out, true));
                }
                '<' => {
                    *at += 1;
                    // Optional content rolls back at the closing delimiter.
                    // A holder boundary can cut through an open group.
                    let (children, closed) = parts(s, at, depth + 1, sql_annotation)?;
                    if closed {
                        out.push(Part::Optional(children));
                    } else {
                        out.extend(children);
                    }
                }
                '%' => out.push(Part::Field(field(s, at)?)),
                '\\' => {
                    *at += 1;
                    let command = s[*at..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphabetic())
                        .collect::<String>();
                    *at += command.len();
                    match command.as_str() {
                        "" => {
                            // SQL ANNOTATION consumes a bare control marker;
                            // FormDoc.abstract and document cards preserve it.
                            if s[*at..].starts_with('\\') {
                                *at += 1;
                                out.push(Part::Text("\\".into()));
                            } else if !sql_annotation || !s[*at..].starts_with(char::is_whitespace)
                            {
                                out.push(Part::Text("\\".into()));
                            }
                        }
                        "list" | "group" => {
                            let n = field(s, at)?
                                .parse()
                                .map_err(|_| "Form command attribute invalid")?;
                            out.push(if command == "list" {
                                Part::List(n)
                            } else {
                                Part::Group(n)
                            });
                        }
                        "listscript" => {
                            whitespace(s, at);
                            let name = s[*at..]
                                .chars()
                                .take_while(|c| c.is_alphanumeric() || *c == '_')
                                .collect::<String>();
                            *at += name.len();
                            let after_name = *at;
                            whitespace(s, at);
                            let sort = if s[*at..].starts_with("\\sort") {
                                *at += 5;
                                Some(
                                    field(s, at)?
                                        .parse()
                                        .map_err(|_| "listscript sort invalid")?,
                                )
                            } else {
                                *at = after_name;
                                None
                            };
                            let rest = s[*at..].trim_start_matches([' ', '\t']);
                            if let Some(next) = rest
                                .strip_prefix("\r\n")
                                .or_else(|| rest.strip_prefix(['\n', '\r']))
                            {
                                let blank = next.trim_start_matches([' ', '\t']);
                                let next = if next.len() != blank.len() {
                                    blank
                                        .strip_prefix("\r\n")
                                        .or_else(|| blank.strip_prefix(['\n', '\r']))
                                        .unwrap_or(next)
                                } else {
                                    next
                                };
                                *at = s.len() - next.len();
                            } else if s[*at..].starts_with([' ', '\t']) {
                                *at += 1;
                            }
                            out.push(Part::ScriptList(name, sort));
                        }
                        "listauto" => {
                            let area =
                                field(s, at)?.parse().map_err(|_| "listauto area invalid")?;
                            let attr = field(s, at)?
                                .parse()
                                .map_err(|_| "listauto attribute invalid")?;
                            whitespace(s, at);
                            let mut sort = None;
                            if s[*at..].starts_with("\\sort") {
                                *at += 5;
                                sort = Some(
                                    field(s, at)?.parse().map_err(|_| "listauto sort invalid")?,
                                );
                            }
                            out.push(Part::AutoList(area, attr, sort));
                        }
                        _ => {
                            return Err(
                                format!("Form template command not implemented: {command}").into()
                            )
                        }
                    }
                }
                _ => {
                    let text = tail
                        .chars()
                        .take_while(|c| {
                            !matches!(
                                c,
                                '<' | '>' | '%' | '\\' | '\u{fdd0}' | '\u{fdd1}' | '\u{fdd2}'
                            )
                        })
                        .collect::<String>();
                    *at += text.len();
                    out.push(Part::Text(text));
                }
            }
            if out.len() > 16384 {
                return Err("Form template item limit".into());
            }
        }
        Ok((out, false))
    }
    parts(source, &mut 0, 0, sql_annotation).map(|(items, _)| items)
}
fn needs_script(parts: &[Part]) -> bool {
    parts.iter().any(|p| match p {
        Part::Field(key) => key.parse::<u16>().is_err(),
        Part::ScriptList(..) => true,
        Part::Optional(items) => needs_script(items),
        _ => false,
    })
}
fn object(values: impl IntoIterator<Item = (String, Value)>) -> Value {
    Value::Object(Rc::new(RefCell::new(values.into_iter().collect())))
}
fn array(values: Vec<Value>) -> Value {
    let n = values.len();
    let mut m: HashMap<_, _> = values
        .into_iter()
        .enumerate()
        .map(|(i, v)| (i.to_string(), v))
        .collect();
    m.insert("length".into(), Value::numeric(n as f64));
    Value::Array(Rc::new(RefCell::new(m)))
}
impl Runtime<'_> {
    pub(super) fn format_object(&self, kind: &str, values: Vec<Value>) -> Result<Value, Fault> {
        let methods: &[&str] = match kind {
            "KodeksFormatParser" => &["parse", "setHandler", "setErrorHandler"],
            "KodeksDOMParser" => &["parse", "setHandler", "setErrorHandler"],
            "KodeksFormatRTFWriter" => &[],
            "KodeksFormatHTMLWriter" => &[
                "setHyperlinkConverter",
                "setPictureConverter",
                "setListConverter",
                "setContentsConverter",
                "setAnchorConverter",
                "setContextDecor",
                "setTitle",
            ],
            "node" => &["createRange", "nodeByLocation"],
            "NodeLocationInAncestorContainer" => &["toString"],
            "listAttribute" => &["list"],
            "range" => &[
                "selectNode",
                "setStartBefore",
                "setEndAfter",
                "setStart",
                "setEnd",
            ],
            "Abstract" => &["IsBullet"],
            "situations" => &["add", "pushElement", "addAttribute"],
            "KodeksTextSections" => &["searchForSectionByElement"],
            "attributes" => &["getNamedItem"],
            _ => return Err("Unknown format object".into()),
        };
        if kind == "NodeLocationInAncestorContainer" {
            return format_dom::location(&values);
        }
        let name = match kind {
            "KodeksFormatHTMLWriter" | "KodeksFormatRTFWriter" => "DocumentHnadler",
            "node" => "Node",
            "attributes" => "AttributesList",
            "range" => "Range",
            _ => kind,
        };
        let mut fields = HashMap::from([
            ("\0kind".into(), Value::String(kind.into())),
            ("\0typename".into(), Value::String(name.into())),
        ]);
        if kind == "KodeksFormatRTFWriter" {
            if !matches!(values.as_slice(), [Value::HttpOutput]) {
                return Err("RTF writer requires HTTP Output()".into());
            }
            fields.insert(
                "documentArea".into(),
                object([(
                    "propertiesWords".into(),
                    Value::String(String::new().into()),
                )]),
            );
            let styles = super::report_rtf::styles();
            *self.rtf_styles.borrow_mut() = Some(styles.clone());
            fields.insert("\0styles".into(), styles);
        }
        for method in methods {
            fields.insert((*method).into(), Value::Native(format!("format.{method}")));
        }
        if let Some(value) = values.first() {
            fields.insert("\0field".into(), value.clone());
        }
        if kind == "node" {
            fields.insert(
                "attributes".into(),
                self.format_object("attributes", values.clone())?,
            );
        }
        if kind == "KodeksTextSections" {
            fields.insert(
                "startSituations".into(),
                self.format_object("situations", vec![])?,
            );
            fields.insert(
                "finishSituations".into(),
                self.format_object("situations", vec![])?,
            );
            // Full-field conversion is bounded by the document field limit. No
            // synthetic chapter boundaries are inferred from plain line breaks.
            fields.insert("borders".into(), Value::Null);
        }
        Ok(object(fields))
    }
    pub(super) fn format_call(
        &mut self,
        name: &str,
        receiver: Option<Value>,
        values: Vec<Value>,
    ) -> Result<Value, Fault> {
        let Some(Value::Object(o)) = receiver else {
            return Err("format receiver missing".into());
        };
        let kind = o
            .borrow()
            .get("\0kind")
            .map(Value::text)
            .unwrap_or_default();
        let name = name.trim_start_matches("format.");
        match name {
            "toString" if kind == "NodeLocationInAncestorContainer" => {
                Ok(o.borrow().get("\0field").cloned().unwrap_or(Value::Null))
            }
            "abstract" if kind == "form" => self.form_abstract(&o),
            "IsBullet" if kind == "Abstract" => Ok(Value::Bool(true)),
            "nodeByLocation" if kind == "node" => format_dom::lookup_node(&o, values.first()),
            "list" if kind == "listAttribute" => {
                let value = o
                    .borrow()
                    .get("\0field")
                    .cloned()
                    .ok_or("List attribute missing")?;
                self.copy_form_list(value)
            }
            "searchForSectionByElement" if kind == "KodeksTextSections" => {
                if values.len() != 1 {
                    return Err("section search expects an element name".into());
                }
                // The renderer emits the full field (borders == null), so no
                // chapter index exists. The original KS selects full-text mode.
                Ok(Value::Null)
            }
            "getNamedItem" if kind == "attributes" => {
                if values.len() != 1 {
                    return Err("getNamedItem expects a name".into());
                }
                let field = o
                    .borrow()
                    .get("\0field")
                    .cloned()
                    .ok_or("node field missing")?;
                if values[0].text() == "list" && matches!(field, Value::List(_)) {
                    return self.format_object("listAttribute", vec![field]);
                }
                if values[0].text() != "context-count" {
                    if let Some(item) = format_dom::named_attribute(&o, &values[0].text()) {
                        return Ok(item);
                    }
                }
                if values[0].text() != "context-count" {
                    return Ok(Value::Null);
                }
                if !matches!(&field, Value::StoredField(_) | Value::RichField(_)) {
                    return Ok(Value::Null);
                }
                let count = self.rich_html(&field)?.matches("<A NAME=\"C").count();
                Ok(object([("value".into(), Value::numeric(count as f64))]))
            }
            "setContextDecor" if kind == "KodeksFormatHTMLWriter" => {
                if values.len() != 6 {
                    return Err("setContextDecor expects six arguments".into());
                }
                o.borrow_mut()
                    .insert("\0contextDecor".into(), array(values));
                Ok(Value::Null)
            }
            "parse" if kind == "KodeksFormatParser" => {
                if values.len() != 1 {
                    return Err("format parse expects field".into());
                }
                if matches!(&values[0], Value::Null) {
                    return Err(Fault::api(7002, ""));
                }
                let handler = o.borrow().get("\0setHandler").cloned();
                // Preserve the node-returning form without an explicit handler.
                if let Some(Value::Object(writer)) = handler {
                    if writer.borrow().get("\0kind").map(Value::text).as_deref()
                        == Some("KodeksFormatRTFWriter")
                    {
                        if matches!(&values[0], Value::RichField(_)) {
                            self.binary_output =
                                Some(super::report_rtf::render(&values[0], &writer)?);
                            self.output.clear();
                            return self.format_object("node", values);
                        }
                        let page = match writer.borrow().get("documentArea") {
                            Some(Value::Object(o)) => o
                                .borrow()
                                .get("propertiesWords")
                                .map(Value::text)
                                .unwrap_or_default(),
                            _ => String::new(),
                        };
                        let field = match &values[0] {
                            Value::StoredField(f) => f.clone(),
                            Value::WritableField(f) => std::sync::Arc::new(f.snapshot()?),
                            _ => return Err("RTF export requires a stored text field".into()),
                        };
                        let bytes = crate::rich_text::rtf(field.data(), &page)?;
                        self.binary_output = Some(bytes);
                        self.output.clear();
                        return self.format_object("node", values);
                    }
                    let node = self.form_root(&values[0])?;
                    self.emit_form(&node, &writer, None, None)?;
                    return Ok(node);
                }
                self.form_root(&values[0])
            }
            "createRange" if kind == "node" => {
                let range = self.format_object("range", vec![Value::Object(o)])?;
                Ok(range)
            }
            "selectNode" | "setStartBefore" | "setEndAfter" | "setStart" | "setEnd"
                if kind == "range" =>
            {
                format_dom::adjust_range(&o, name, &values)
            }
            "parse" if kind == "KodeksDOMParser" => {
                let Some(Value::Object(range)) = values.first() else {
                    return Err("DOM parse expects range".into());
                };
                let root = range
                    .borrow()
                    .get("\0field")
                    .cloned()
                    .ok_or("range root missing")?;
                let handler = o.borrow().get("\0setHandler").cloned();
                if let Some(Value::Object(writer)) = handler {
                    self.emit_form(&root, &writer, Some(&o), Some(range))?;
                } else {
                    let html = self.form_plain(&root)?;
                    self.write(&html)?;
                }
                Ok(Value::Null)
            }
            "add" | "pushElement" | "addAttribute" => {
                let list = self.format_object("situations", values)?;
                let key = o.borrow().len().to_string();
                if o.borrow().len() > 1024 {
                    return Err("section rule limit".into());
                }
                o.borrow_mut().insert(key, list.clone());
                Ok(list)
            }
            name if name.starts_with("set") => {
                if values.is_empty() || values.len() > 2 {
                    return Err("format setter arguments".into());
                }
                o.borrow_mut()
                    .insert(format!("\0{name}"), values[0].clone());
                Ok(Value::Null)
            }
            _ => Err(format!("{kind}.{name} is not implemented").into()),
        }
    }
    pub(super) fn make_form(&mut self, name: &str, args: Vec<Value>) -> Result<Value, Fault> {
        let form = self
            .try_make_form(args)?
            .ok_or("FormDoc: default form missing")?;
        form.borrow_mut()
            .insert("\0typename".into(), Value::String(name.into()));
        Ok(Value::Object(form))
    }
    fn try_make_form(&mut self, args: Vec<Value>) -> Result<Option<Object>, Fault> {
        let Some(Value::Document(oid, scope, props)) = args.first().cloned() else {
            return Err("FormDoc expects a document".into());
        };
        let form_started = std::time::Instant::now();
        let record = self.handle_record(oid, scope, &props)?;
        let mut selected = None;
        if let Some(Value::Document(id, _, _)) = args.get(2) {
            selected = Some(*id);
        } else {
            // Native FormDoc resolves the stored form link with link checking,
            // like Attr(1100). A dangling link does not disable the area form.
            // Only an absent target is skipped; I/O and decoding errors remain
            // errors, and an explicitly requested form is still mandatory.
            for field in record
                .fields
                .iter()
                .filter(|f| f.id == 1100 && f.wire_type == 5)
            {
                if let crate::db::fields::Value::Integer(id) = field.value {
                    match self.read_document(id, scope) {
                        Ok(_) => {
                            selected = Some(id);
                            break;
                        }
                        Err(Fault::Script(_)) => continue,
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        let form_oid = if let Some(id) = selected {
            id
        } else {
            let host = self
                .dbhost
                .as_ref()
                .ok_or("FormDoc requires a database")?
                .borrow();
            let ids = host.query(
                scope,
                &format!(
                    "SELECT OID FROM \"Формы\" WHERE \"Область\"={}",
                    65536 + u32::from(record.area)
                ),
            )?;
            let mut live = Vec::new();
            for id in ids {
                if let Some(r) = host.read(scope, id)? {
                    if r.area==1002&&r.fields.iter().any(|f|f.id==3&&matches!(f.value,crate::db::fields::Value::Integer(a) if a==65536+u32::from(record.area))){live.push(id);}
                }
            }
            live.sort_unstable();
            live.dedup();
            if live.is_empty() {
                return Ok(None);
            }
            if live.len() != 1 {
                return Err(format!(
                    "FormDoc: expected one default form for area {}, got {}",
                    record.area,
                    live.len()
                )
                .into());
            }
            live[0]
        };
        if self.profile_functions {
            let elapsed = form_started.elapsed().as_micros();
            let entry = self
                .function_times
                .entry("[FormDoc select]".into())
                .or_default();
            entry.0 += 1;
            entry.1 += elapsed;
            entry.2 += elapsed;
        }
        let doc = Value::Document(oid, scope, props);
        let form = Rc::new(RefCell::new(HashMap::from([
            ("\0kind".into(), Value::String("form".into())),
            ("\0definition".into(), Value::integer(i64::from(form_oid))),
            ("\0owner".into(), doc.clone()),
            ("doc".into(), doc),
            ("abstract".into(), Value::Native("format.abstract".into())),
            ("reserved".into(), object([])),
        ])));
        // Tabs, the form's own methods and the document can reference each
        // other. Use the same reachability traversal as document closures.
        self.track_document_properties(&form);
        Ok(Some(form))
    }
    fn target(form: &Object) -> Result<(u32, u32, Object, u32), Fault> {
        let fields = form.borrow();
        let Some(Value::Document(oid, scope, props)) = fields.get("\0owner") else {
            return Err(Fault::api(7002, ""));
        };
        let id = fields
            .get("\0definition")
            .ok_or("Form definition missing")?
            .number()? as u32;
        Ok((*oid, *scope, props.clone(), id))
    }
    pub(super) fn read_member(&mut self, base: Value, key: String) -> Result<Value, Fault> {
        if key == "holder" {
            if let Value::Object(form) = &base {
                let init = {
                    let fields = form.borrow();
                    fields.contains_key("\0definition")
                        && fields.contains_key("\0owner")
                        && !fields.contains_key("holder")
                        && !fields.contains_key("\0loading")
                };
                if init {
                    form.borrow_mut()
                        .insert("\0loading".into(), Value::Bool(true));
                    let result = self.load_holder(form);
                    form.borrow_mut().remove("\0loading");
                    result?;
                }
            }
        }
        self.member(base, key)
    }
    fn form_program(
        &mut self,
        form: &Object,
        definition: &crate::db::fields::Record,
        form_oid: u32,
    ) -> Result<(), Fault> {
        if form.borrow().contains_key("\0form_script") {
            return Ok(());
        }
        if self.include_depth >= 32 {
            return Err("Form script recursion limit".into());
        }
        let program = self.record_program(definition, 7, &format!("FormDoc({form_oid})"))?;
        {
            let mut fields = form.borrow_mut();
            fields.insert("\0form_script".into(), Value::Bool(true));
            fields.insert("_is_html".into(), Value::Bool(false));
        }
        if let Some(program) = program {
            self.include_depth += 1;
            let target = form.borrow()["\0owner"].clone();
            form.borrow_mut().insert("this".into(), target);
            let globals = self.scopes[0].clone();
            let old = std::mem::replace(&mut self.scopes, vec![globals, form.clone()]);
            let old_with = std::mem::take(&mut self.with_objects);
            let result = self.list(&program);
            self.scopes = old;
            self.with_objects = old_with;
            self.include_depth -= 1;
            form.borrow_mut().remove("this");
            if result.is_err() {
                form.borrow_mut().remove("\0form_script");
            }
            result?;
        }
        Ok(())
    }
    fn load_holder(&mut self, form: &Object) -> Result<(), Fault> {
        let (oid, scope, props, form_oid) = Self::target(form)?;
        let form_started = std::time::Instant::now();
        let definition = self.read_document(form_oid, scope)?;
        let form_loaded = std::time::Instant::now();
        let structure = definition
            .fields
            .iter()
            .find(|f| f.id == 4 && f.wire_type == 4)
            .ok_or("FormDoc structure missing")?;
        let boundaries = format_dom::paragraph_offsets(structure)?;
        let structure = crate::db::decode(crate::document::bytes(structure)?);
        self.form_program(form, &definition, form_oid)?;
        let form_executed = std::time::Instant::now();
        static HOLDERS: OnceLock<regex::Regex> = OnceLock::new();
        let pattern = HOLDERS.get_or_init(|| {
            regex::Regex::new(r"\\(text|autotext|scripttext|form|script)\s+").unwrap()
        });
        let matches = pattern.captures_iter(&structure).collect::<Vec<_>>();
        let mut tabs = Vec::new();
        let mut auto_attr = 0xf000u16;
        let mut script_attr = 0xf400u16;
        for (i, c) in matches.iter().enumerate() {
            let kind = &c[1];
            if matches!(kind, "script" | "form") {
                continue;
            }
            let start = c.get(0).unwrap().end();
            let end = matches
                .get(i + 1)
                .map(|m| m.get(0).unwrap().start())
                .unwrap_or(structure.len());
            let section =
                structure[start..end].trim_matches(|c| matches!(c, '\r' | '\n' | '<' | '>' | ' '));
            let (line, _body) = section.split_once('\n').unwrap_or((section, ""));
            let mut paragraph_format = 0;
            let mut newline = false;
            let (attr, name, source) = if kind == "text" {
                let (number, name) = line
                    .trim()
                    .split_once(char::is_whitespace)
                    .ok_or("text holder requires attribute and name")?;
                (
                    number
                        .parse::<u16>()
                        .map_err(|_| "invalid holder attribute")?,
                    name.trim().to_string(),
                    String::new(),
                )
            } else if kind == "scripttext" {
                let (function, name) = line
                    .trim()
                    .split_once(char::is_whitespace)
                    .unwrap_or((line.trim(), ""));
                if function.is_empty() {
                    return Err("scripttext requires function".into());
                }
                let attr = script_attr;
                script_attr = script_attr
                    .checked_add(1)
                    .ok_or("Too many scripts in form")?;
                (attr, name.trim().to_string(), function.to_string())
            } else {
                let attr = auto_attr;
                auto_attr = auto_attr
                    .checked_add(1)
                    .ok_or("Too many text fields in form")?;
                let raw = &structure[start..end];
                let split = raw
                    .find(['%', '\\', '<', '\n', '\r', '\0'])
                    .unwrap_or(raw.len());
                let name = raw[..split].trim_end();
                // One delimiter belongs to the holder declaration. Extra
                // spaces and line breaks are part of the first paragraph.
                let mut body_start = start + name.len();
                if let Some(delimiter) = structure[body_start..end]
                    .chars()
                    .next()
                    .filter(|c| c.is_whitespace())
                {
                    newline = matches!(delimiter, '\r' | '\n');
                    body_start += delimiter.len_utf8();
                    if delimiter == '\r' && structure[body_start..end].starts_with('\n') {
                        body_start += 1;
                    }
                }
                let mut body_end = end;
                if structure[body_start..end].ends_with('<') {
                    body_end -= 1;
                }
                let (fmt, source) =
                    format_dom::marked_template(&structure, &boundaries, body_start, body_end)?;
                paragraph_format = fmt;
                (attr, name.to_string(), source)
            };
            let tab = Rc::new(Tab {
                oid,
                scope,
                attr,
                kind: kind.into(),
                name,
                source,
                format: paragraph_format,
                newline,
                form: form.clone(),
                field: RefCell::new(None),
            });
            tabs.push(Value::FormTab(tab));
        }
        if self.profile_functions {
            for (name, elapsed) in [
                ("[FormDoc load]", form_loaded.duration_since(form_started)),
                (
                    "[FormDoc execute]",
                    form_executed.duration_since(form_loaded),
                ),
                ("[FormDoc tabs]", form_executed.elapsed()),
            ] {
                let entry = self.function_times.entry(name.into()).or_default();
                entry.0 += 1;
                entry.1 += elapsed.as_micros();
                entry.2 += elapsed.as_micros();
            }
        }
        if tabs.len() > 128 {
            return Err("FormDoc holder limit".into());
        }
        if self.profile_functions {
            let elapsed = form_started.elapsed().as_micros();
            let entry = self
                .function_times
                .entry("[FormDoc construction]".into())
                .or_default();
            entry.0 += 1;
            entry.1 += elapsed;
            entry.2 += elapsed;
        }
        for value in &tabs {
            if let Value::FormTab(tab) = value {
                if tab.kind != "text" {
                    props
                        .borrow_mut()
                        .insert(format!("\0holder:{}", tab.attr), value.clone());
                }
            }
        }
        let holder = array(tabs);
        if let Value::Array(o) = &holder {
            o.borrow_mut().insert("\0holder".into(), Value::Bool(true));
        }
        form.borrow_mut().insert("holder".into(), holder);
        Ok(())
    }
    fn form_function(
        &mut self,
        form: &Object,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, Fault> {
        let (oid, scope, object, _) = Self::target(form)?;
        let function = match form.borrow().get(name).cloned() {
            Some(value) => value,
            None => self.get(name)?,
        };
        let Value::Function(f) = function else {
            return Err(format!("Form function {name} unavailable").into());
        };
        // Library substitutions can be defined outside the form. Give only
        // this invocation a place to set the HTML flag. It must neither leak
        // to the request nor let a previous call mark plain data as markup.
        form.borrow_mut()
            .insert("_is_html".into(), Value::Bool(false));
        let mut target = f;
        let mut flag = None;
        if !target.env.iter().any(|env| Rc::ptr_eq(env, form)) {
            let mut local = (*target).clone();
            let mut env = (*local.env).clone();
            let flags = Rc::new(RefCell::new(HashMap::from([(
                "_is_html".into(),
                Value::Bool(false),
            )])));
            env.push(flags.clone());
            flag = Some(flags);
            local.env = Rc::new(env);
            target = Rc::new(local);
        }
        let result = self.invoke(
            target,
            args,
            Some(Value::Document(oid, scope, object)),
            name.into(),
        );
        if let Some(flags) = flag {
            let is_html = flags.borrow().get("_is_html").is_some_and(Value::truth);
            form.borrow_mut()
                .insert("_is_html".into(), Value::Bool(is_html));
        }
        if std::env::var_os("KODEKS_TRACE").is_some_and(|v| v == "1") {
            if let Err(e) = &result {
                eprintln!("Form function {name} document {oid}: {e:?}");
            }
        }
        result
    }
    pub(super) fn tab_field(&mut self, tab: &Tab) -> Result<Value, Fault> {
        if tab.kind == "text" {
            return self.document_attr(
                tab.oid,
                tab.scope,
                &[
                    Value::numeric(tab.attr as f64),
                    Value::Bool(false),
                    Value::numeric(4.0),
                ],
            );
        }
        if let Some(v) = tab.field.borrow().as_ref() {
            return Ok(v.clone());
        }
        let field = Rc::new(RefCell::new(RichText {
            attr: tab.attr,
            ..Default::default()
        }));
        if tab.kind == "scripttext" {
            self.form_function(
                &tab.form,
                &tab.source,
                vec![Value::RichField(field.clone())],
            )?;
        } else {
            let (rendered, _) = self.render_parts(
                &tab.form,
                tab.oid,
                tab.scope,
                &template(&tab.source, false)?,
                0,
                None,
            )?;
            rendered.install(&field, tab.format, tab.newline)?;
        }
        let value = Value::RichField(field);
        *tab.field.borrow_mut() = Some(value.clone());
        Ok(value)
    }
    pub(super) fn rich_html(&mut self, field: &Value) -> Result<String, Fault> {
        let node = self.form_root(field)?;
        self.form_plain(&node)
    }
    pub(super) fn form_field_is_empty(&mut self, field: &Value) -> Result<bool, Fault> {
        if let Value::RichField(text) = field {
            for part in &text.borrow().parts()? {
                if let Some(Value::List(list)) = part.borrow().get("List") {
                    if self.list_len(&list.borrow())? != 0 {
                        // Tab visibility needs existence, not annotations for
                        // every document on every page of every tab.
                        return Ok(false);
                    }
                }
            }
        }
        Ok(is_empty_html(&self.rich_html(field)?))
    }
    fn form_abstract(&mut self, form: &Object) -> Result<Value, Fault> {
        let (oid, scope, props, definition) = Self::target(form)?;
        let (rendered, format) =
            self.annotation_parts(oid, scope, Some((props, definition)), true)?;
        let text = rendered.plain_html();
        let (title, tail) = text.split_once("<BR>").unwrap_or((&text, ""));
        let mut parts = Rendered::default();
        if !title.is_empty() {
            parts.push(Piece::Link(oid, title.into()));
        }
        if !tail.is_empty() {
            parts.push(Piece::Html(format!("<BR>{tail}")));
        }
        let field = Rc::new(RefCell::new(RichText::default()));
        parts.install(&field, format, false)?;
        self.format_object("Abstract", vec![Value::RichField(field)])
    }
    pub(super) fn sql_annotation_html(&mut self, oid: u32, scope: u32) -> Result<String, Fault> {
        self.annotation_parts(oid, scope, None, false)
            .map(|(r, _)| r.annotation(self.path.trim_end_matches('/')))
    }
    fn annotation_parts(
        &mut self,
        oid: u32,
        scope: u32,
        definition: Option<(Object, u32)>,
        omit_empty: bool,
    ) -> Result<(Rendered, u16), Fault> {
        if self.include_depth >= 24 {
            return Err("List annotation nesting limit".into());
        }
        self.include_depth += 1;
        let outer_annotation_depth = self.form_annotation_depth;
        self.form_annotation_depth = if omit_empty {
            outer_annotation_depth + 1
        } else {
            0
        };
        // An abstract uses its own program. It must not initialize the holder,
        // modify another form's visibility or retain per-row function cycles.
        let result = (|| {
            let (owner, id) = if let Some((props, id)) = definition {
                (Value::Document(oid, scope, props), Some(id))
            } else {
                (self.document(oid, scope), None)
            };
            let mut args = vec![owner];
            if let Some(id) = id {
                args.push(Value::Null);
                args.push(self.document(id, scope));
            }
            let Some(form) = self.try_make_form(args)? else {
                let r = self.read_document(oid, scope)?;
                let title = r.string(1).map(crate::db::decode).unwrap_or_default();
                return Ok((Rendered::html(crate::monitor::escape(&title)), 0));
            };
            let (_, _, _, id) = Self::target(&form)?;
            let record = self.read_document(id, scope)?;
            let Some(f) = record.fields.iter().find(|f| f.id == 5 && f.wire_type == 4) else {
                return Ok((Rendered::default(), 0));
            };
            let source = crate::db::decode(crate::document::bytes(f)?);
            let (format, source) = if omit_empty {
                format_dom::marked_template(
                    &source,
                    &format_dom::paragraph_offsets(f)?,
                    0,
                    source.len(),
                )?
            } else {
                (0, source)
            };
            let parts = template(&source, !omit_empty)?;
            let output = (|| {
                if needs_script(&parts) {
                    self.form_program(&form, &record, id)?;
                }
                let (r, _) = self.render_parts(&form, oid, scope, &parts, 0, None)?;
                Ok((r, format))
            })();
            form.borrow_mut().clear();
            output
        })();
        self.form_annotation_depth = outer_annotation_depth;
        self.include_depth -= 1;
        result
    }
    fn field_html_at(
        &self,
        oid: u32,
        scope: u32,
        attr: u16,
        occurrence: Option<usize>,
    ) -> Result<(Rendered, bool), Fault> {
        let record = self.read_document(oid, scope)?;
        let mut result = Rendered::default();
        let mut present = false;
        if attr == 32766 {
            return Ok((Rendered::html(oid.to_string()), true));
        }
        for (index, f) in record.fields.iter().filter(|f| f.id == attr).enumerate() {
            if occurrence.is_some_and(|n| n != index) {
                continue;
            }
            use crate::db::fields::Value as F;
            let html = match &f.value {
                F::String(b) => {
                    let text = crate::db::decode(b);
                    crate::rich_text::fragment(&text).replace('\'', "&#39;")
                }
                F::Date(d) => format!(
                    "{:02}.{:02}.{:04}",
                    d[3],
                    d[2],
                    i16::from_le_bytes([d[0], d[1]])
                ),
                F::Timestamp(b) => format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:02}",
                    u16::from_be_bytes([b[0], b[1]]),
                    b[2],
                    b[3],
                    b[4],
                    b[5],
                    b[6],
                    b[7]
                ),
                F::Integer(link) => {
                    let linked = match self.read_document(*link, scope) {
                        Ok(r) => r,
                        Err(Fault::Script(_)) => continue,
                        Err(e) => return Err(e),
                    };
                    let title = linked
                        .string(1)
                        .map(crate::db::decode)
                        .unwrap_or_else(|| link.to_string());
                    if present {
                        result.push(Piece::Html(", ".into()));
                    }
                    result.push(Piece::Link(
                        *link,
                        crate::rich_text::fragment(&title).replace('\'', "&#39;"),
                    ));
                    present = true;
                    continue;
                }
                _ => {
                    return Err(format!(
                        "Form field {} type {} is not implemented",
                        f.id, f.wire_type
                    )
                    .into())
                }
            };
            // Native cards show present empty fields, annotations omit them.
            if !html.is_empty() || self.form_annotation_depth == 0 {
                if present {
                    result.push(Piece::Html(", ".into()));
                }
                result.push(Piece::Html(html));
                present = true;
            }
        }
        Ok((result, present))
    }
    fn render_parts(
        &mut self,
        form: &Object,
        oid: u32,
        scope: u32,
        parts: &[Part],
        depth: usize,
        occurrence: Option<usize>,
    ) -> Result<(Rendered, bool), Fault> {
        if depth > 32 {
            return Err("Form rendering nesting limit".into());
        }
        let mut out = Rendered::default();
        let mut present = false;
        for (index, part) in parts.iter().enumerate() {
            let (html, has_value) = match part {
                Part::Font(flags) => (Rendered::one(Piece::Font(*flags)), false),
                Part::Paragraph(format) => (Rendered::one(Piece::Paragraph(*format)), false),
                Part::Text(s) => (Rendered::html(crate::rich_text::fragment(s)), false),
                Part::Field(name) => {
                    if let Ok(attr) = name.parse::<u16>() {
                        self.field_html_at(oid, scope, attr, occurrence)?
                    } else {
                        let lookup = match form.borrow().get(name).cloned() {
                            Some(value) => value,
                            None => self.get(name)?,
                        };
                        let value = if matches!(lookup, Value::Function(_)) {
                            // Native form substitutions leave a failed script field empty.
                            // A missing case link in FilesToDoc must not hide the card;
                            // execution limits and other runtime faults still propagate.
                            match self.form_function(form, name, vec![]) {
                                Ok(v) => v,
                                Err(Fault::Script(_)) => Value::Null,
                                Err(e) => return Err(e),
                            }
                        } else {
                            lookup.clone()
                        };
                        let text = if matches!(value, Value::Null) {
                            String::new()
                        } else {
                            value.text()
                        };

                        let html = matches!(lookup, Value::Function(_))
                            && form.borrow().get("_is_html").is_some_and(Value::truth);
                        (
                            if (html
                                || matches!(value, Value::StoredField(_) | Value::WritableField(_)))
                                && !text.is_empty()
                            {
                                Rendered::one(Piece::Raw(text.clone()))
                            } else {
                                Rendered::html(crate::rich_text::fragment(&text))
                            },
                            !text.is_empty(),
                        )
                    }
                }
                Part::Optional(children) => {
                    let (html, has) =
                        self.render_parts(form, oid, scope, children, depth + 1, occurrence)?;
                    (if has { html } else { Rendered::default() }, has)
                }
                Part::List(attr) => {
                    let record = self.read_document(oid, scope)?;
                    let ids = record
                        .fields
                        .iter()
                        .filter(|f| f.id == *attr && f.wire_type == 5)
                        .filter_map(|f| {
                            if let crate::db::fields::Value::Integer(id) = f.value {
                                Some(id)
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>();
                    let has = !ids.is_empty();
                    let list = super::record_list::RecordList {
                        scope,
                        area: 0,
                        order: None,
                        conditions: vec![],
                        condition_error: [0; 3],
                        literal_substrings: vec![],
                        query_all: false,
                        ids: super::record_list::ListIds::new(Some(ids)),
                    };
                    (
                        Rendered::list(
                            Value::List(Rc::new(super::super::shared_cell::LocalCell::new(list))),
                            has,
                        ),
                        has,
                    )
                }
                Part::AutoList(area_id, attr, sort) => {
                    let ids = {
                        let host = self
                            .dbhost
                            .as_ref()
                            .ok_or("listauto requires database")?
                            .borrow();
                        let schema = host.schema(scope)?;
                        let area = schema.areas.get(area_id).ok_or("listauto area absent")?;
                        let field = area.fields.get(attr).ok_or("listauto field absent")?;
                        let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
                        let mut sql = format!(
                            "SELECT OID FROM {} WHERE {}={oid}",
                            quote(&area.name),
                            quote(&field.name)
                        );
                        if let Some(attr) = sort {
                            let sort = area.fields.get(attr).ok_or("listauto sort field absent")?;
                            sql.push_str(&format!(" ORDER BY {}", quote(&sort.name)));
                        }
                        host.query(scope, &sql)?
                    };
                    let has = !ids.is_empty();
                    let list = super::record_list::RecordList {
                        scope,
                        area: *area_id,
                        order: sort.map(|attr| vec![attr]),
                        conditions: vec![],
                        condition_error: [0; 3],
                        literal_substrings: vec![],
                        query_all: false,
                        ids: super::record_list::ListIds::new(Some(ids)),
                    };
                    (
                        Rendered::list(
                            Value::List(Rc::new(super::super::shared_cell::LocalCell::new(list))),
                            has,
                        ),
                        has,
                    )
                }
                Part::ScriptList(name, sort) => {
                    let value = self.form_function(form, name, vec![])?;
                    match value {
                        Value::List(l) => {
                            if let Some(attr) = sort {
                                self.list_sort(&mut l.borrow_mut(), *attr)?;
                                l.borrow_mut().order = Some(vec![*attr]);
                            }
                            let has = self.list_len(&l.borrow())? != 0;
                            let html = Rendered::list(Value::List(l), has);
                            (html, has)
                        }
                        Value::Null => (Rendered::one(Piece::Break), false),
                        _ => return Err("listscript must return List".into()),
                    }
                }
                Part::Group(attr) => {
                    let count = self
                        .read_document(oid, scope)?
                        .fields
                        .iter()
                        .filter(|f| f.id == *attr)
                        .count();
                    for n in 0..count {
                        let (html, has) = self.field_html_at(oid, scope, *attr, Some(n))?;
                        out.extend(html)?;
                        present |= has;
                        let (html, has) = self.render_parts(
                            form,
                            oid,
                            scope,
                            &parts[index + 1..],
                            depth + 1,
                            Some(n),
                        )?;
                        out.extend(html)?;
                        present |= has;
                        if n + 1 < count {
                            out.push(Piece::Html("<BR>\n".into()));
                        }
                    }
                    return Ok((out, present));
                }
            };
            out.extend(html)?;
            present |= has_value;
        }
        Ok((out, present))
    }
}
