//! Generated text fields retain their paragraph, hyperlink and object list
//! boundaries. KS owns the converters and the navigation policy. Never parse
//! the HTML of a field to recover executable callbacks or record numbers.
use super::{form_doc::RichText, Fault, Object, Runtime, Value};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

fn object<const N: usize>(fields: [(&str, Value); N]) -> Object {
    Rc::new(RefCell::new(
        fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    ))
}
fn property(o: &Object, name: &str) -> Value {
    o.borrow().get(name).cloned().unwrap_or(Value::Null)
}
fn string(s: &str) -> Value {
    Value::String(s.into())
}

pub(super) struct Section {
    at: usize,
    pub(super) format: u16,
    styles: Vec<u32>,
}

/// Offsets in a DB4 field count single-byte characters, not UTF-8 bytes.
pub(super) fn paragraph_offsets(field: &crate::db::fields::Field) -> Result<Vec<Section>, Fault> {
    let mut sections = Vec::new();
    for item in crate::rich_text::field_items(field)? {
        if let crate::rich_text::Item::Text {
            format,
            start,
            styles,
            ..
        } = item
        {
            sections.push(Section {
                at: start,
                format,
                styles,
            });
        }
    }
    Ok(sections)
}

pub(super) fn marked_template(
    field: &str,
    sections: &[Section],
    start: usize,
    end: usize,
) -> Result<(u16, String), Fault> {
    let raw = field.get(start..end).ok_or("Invalid holder boundaries")?;
    if sections.is_empty() {
        return Ok((0, raw.into()));
    }
    let first = field[..start].chars().count();
    let mut pos = sections
        .partition_point(|p| p.at <= first)
        .saturating_sub(1);
    let format = sections[pos].format;
    let mut style = field[..start]
        .chars()
        .skip(sections[pos].at)
        .filter(|&c| c == '\0')
        .count();
    let mut out = String::with_capacity(raw.len());
    for (offset, ch) in raw.chars().enumerate() {
        while sections
            .get(pos + 1)
            .is_some_and(|p| p.at <= first + offset)
        {
            pos += 1;
            style = 0;
            out.push_str(&format!("\u{fdd0}{:04x}", sections[pos].format));
        }
        match ch {
            '\0' => {
                let flags = sections[pos].styles.get(style).copied().unwrap_or(0);
                out.push_str(&format!("\u{fdd1}{flags:08x}"));
                style += 1;
            }
            '\x01' => out.push('\u{fdd2}'),
            _ => out.push(ch),
        }
    }
    Ok((format, out))
}

pub(super) enum Piece {
    Html(String),
    Raw(String),
    Font(Option<u32>),
    Link(u32, String),
    List(Value),
    Paragraph(u16),
    Break,
}
#[derive(Default)]
pub(super) struct Rendered {
    pieces: Vec<Piece>,
    bytes: usize,
}
fn font_markup(style: Option<u32>, stack: &mut Vec<String>) -> String {
    let Some(flags) = style else {
        return stack.pop().unwrap_or_default();
    };
    let mut markup = String::new();
    let mut finish = String::new();
    for (bit, name) in ["B", "I", "U", "STRIKE"].iter().enumerate() {
        if flags & (1 << bit) != 0 {
            markup.push_str(&format!("<{name}>"));
            finish.insert_str(0, &format!("</{name}>"));
        }
    }
    stack.push(finish);
    markup
}
// Consecutive literal and substituted fragments form a single text run.
// Whitespace handling must span the substitution boundary, not raw markup.
fn append_fragment(out: &mut String, s: &str) {
    if let Some(tail) = s.strip_prefix(' ') {
        if out.ends_with(' ') || out.ends_with("&nbsp;") || out.ends_with("<BR>\n") {
            out.push_str("&nbsp;");
            out.push_str(tail);
            return;
        }
    }
    out.push_str(s);
}
fn text_data(s: &str) -> String {
    s.replace("<BR>\n", "\n")
        .replace("<BR>", "\n")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&hellip;", "…")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&amp;", "&")
}
impl Rendered {
    pub(super) fn html(s: String) -> Self {
        Self::one(Piece::Html(s))
    }
    pub(super) fn one(p: Piece) -> Self {
        let mut out = Self::default();
        out.push(p);
        out
    }
    pub(super) fn list(list: Value, has: bool) -> Self {
        if has {
            Self::one(Piece::List(list))
        } else {
            Self::one(Piece::Break)
        }
    }
    pub(super) fn push(&mut self, p: Piece) {
        self.bytes += match &p {
            Piece::Html(s) | Piece::Raw(s) | Piece::Link(_, s) => s.len(),
            _ => 1,
        };
        self.pieces.push(p);
    }
    pub(super) fn extend(&mut self, other: Self) -> Result<(), Fault> {
        if self.bytes.saturating_add(other.bytes) > 4 * 1024 * 1024
            || self.pieces.len() + other.pieces.len() > 262144
        {
            return Err("Form output limit".into());
        }
        self.bytes += other.bytes;
        self.pieces.extend(other.pieces);
        Ok(())
    }
    fn flatten(&self, path: Option<&str>) -> String {
        let mut out = String::new();
        let mut stack = Vec::new();
        for item in &self.pieces {
            match item {
                Piece::Html(s) => append_fragment(&mut out, s),
                // A FormDoc abstract is flattened into a fresh text field.
                // Its plain text still passes through the text writer, even
                // if a variable was a raw insertion in the original holder.
                Piece::Raw(s) if path.is_none() => {
                    append_fragment(&mut out, &crate::rich_text::fragment(s))
                }
                Piece::Raw(s) => out.push_str(s),
                Piece::Font(style) => out.push_str(&font_markup(*style, &mut stack)),
                Piece::Link(id, s) => {
                    if let Some(path) = path {
                        out.push_str(&format!(
                            "<A HREF=\"{}?d&amp;nd={id}\" TARGET=\"_top\">{s}</A>",
                            crate::monitor::escape(path)
                        ));
                    } else {
                        out.push_str(s)
                    }
                }
                Piece::Paragraph(_) => out.push_str("<BR>\n"),
                _ => {}
            }
        }
        out
    }
    pub(super) fn annotation(&self, path: &str) -> String {
        self.flatten(Some(path))
    }
    pub(super) fn plain_html(&self) -> String {
        self.flatten(None)
    }
    pub(super) fn install(
        self,
        field: &Rc<RefCell<RichText>>,
        mut format: u16,
        mut newline: bool,
    ) -> Result<(), Fault> {
        let mut runs: Vec<Value> = Vec::new();
        let mut stack = Vec::new();
        for p in self.pieces {
            match p {
                Piece::Html(s) if !s.is_empty() => {
                    let text = if s.contains('…') {
                        s.replace('…', "&hellip;")
                    } else {
                        s
                    };
                    if let Some(Value::String(previous)) = runs.last_mut() {
                        append_fragment(&mut previous.0.borrow_mut(), &text);
                    } else {
                        runs.push(Value::String(text.into()));
                    }
                }
                Piece::Html(_) => {}
                Piece::Raw(s) => runs.push(Value::Object(object([(
                    "\0raw_text",
                    Value::String(s.into()),
                )]))),
                Piece::Link(id, title) => runs.push(Value::Object(object([
                    ("\0id", Value::integer(i64::from(id))),
                    ("\0label", Value::String(title.into())),
                ]))),
                Piece::Font(style) => {
                    let markup = font_markup(style, &mut stack);
                    runs.push(Value::Object(object([
                        ("\0font", Value::String(markup.into())),
                        ("\0start", Value::Bool(style.is_some())),
                        (
                            "\0flags",
                            Value::integer(i64::from(style.unwrap_or_default())),
                        ),
                    ])));
                }
                Piece::List(list) => {
                    push_paragraph(field, format, &mut runs, newline)?;
                    RichText::push(
                        field,
                        object([
                            ("Type", Value::integer(3)),
                            ("\0typename", string("ListObject")),
                            ("List", list),
                        ]),
                    )?;
                }
                Piece::Break => push_paragraph(field, format, &mut runs, newline)?,
                Piece::Paragraph(next) => {
                    push_paragraph(field, format, &mut runs, newline)?;
                    format = next;
                    newline = true;
                }
            }
        }
        push_paragraph(field, format, &mut runs, newline)
    }
}

fn indexed(items: Vec<Value>, kind: &str) -> Value {
    let mut map = HashMap::with_capacity(items.len() + 2);
    map.insert("\0typename".into(), string(kind));
    map.insert("length".into(), Value::integer(items.len() as i64));
    for (i, value) in items.into_iter().enumerate() {
        map.insert(i.to_string(), value);
    }
    Value::Object(Rc::new(RefCell::new(map)))
}
fn items(value: Value) -> Result<Vec<Value>, Fault> {
    let Value::Object(o) = value else {
        return Ok(vec![]);
    };
    let m = o.borrow();
    let n = m.get("length").ok_or("Missing node count")?.number()? as usize;
    if n > 262144 || n > m.len() {
        return Err("Invalid node count".into());
    }
    (0..n)
        .map(|i| {
            m.get(&i.to_string())
                .cloned()
                .ok_or_else(|| Fault::api(813, ""))
        })
        .collect()
}
fn push_paragraph(
    field: &Rc<RefCell<RichText>>,
    fmt: u16,
    runs: &mut Vec<Value>,
    newline: bool,
) -> Result<(), Fault> {
    if runs.is_empty() {
        return Ok(());
    }
    // The Text getter opens a fresh cursor over the bytes represented by
    // these runs. Links carry their display text, never their destination.
    let mut source = String::new();
    let mut control_bytes = 0;
    for run in runs.iter() {
        match run {
            Value::String(s) => source.push_str(&text_data(&s.borrow())),
            Value::Object(o) if o.borrow().contains_key("\0raw_text") => {
                control_bytes += 2;
                source.push_str(&property(o, "\0raw_text").text());
            }
            Value::Object(o) if o.borrow().contains_key("\0id") => {
                control_bytes += 2;
                source.push_str(&text_data(&property(o, "\0label").text()));
            }
            Value::Object(_) => control_bytes += 1,
            _ => return Err("Invalid generated text object".into()),
        }
    }
    if source.ends_with('\n') {
        source.pop();
    }
    let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(&source);
    let stream = super::InputStream::value(&bytes);
    if let Value::ReadStream(s) = &stream {
        // Native length includes non-printing delimiters, readLine skips them.
        s.borrow_mut().encoded_extra = control_bytes;
    }
    RichText::push(
        field,
        object([
            ("\0text_object", Value::Bool(true)),
            ("Text", stream),
            ("Type", Value::integer(1)),
            ("Format", Value::integer(i64::from(fmt))),
            ("\0typename", string("TextObject")),
            ("\0runs", indexed(std::mem::take(runs), "Array")),
            ("\0line_start", Value::Bool(newline)),
        ]),
    )
}

// Node locations contain a little-endian count and a little-endian child
// index per level. Only the relative path goes into URLs, never an address.
fn encode(path: &[u16]) -> String {
    // Each byte is two base-32 digits (10..31 are A..V). Locations
    // with indices below ten look identical to hexadecimal.
    const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let mut s = String::with_capacity(8 + path.len() * 4);
    for n in (path.len() as u32)
        .to_le_bytes()
        .into_iter()
        .chain(path.iter().flat_map(|i| i.to_le_bytes()))
    {
        s.push(DIGITS[usize::from(n / 32)] as char);
        s.push(DIGITS[usize::from(n % 32)] as char);
    }
    s
}
fn decode(s: &str) -> Result<Vec<u16>, Fault> {
    if s.len() < 8 || s.len() > 8 + 4 * 128 || s.len() % 4 != 0 || !s.is_ascii() {
        return Err(Fault::api(813, ""));
    }
    let bytes = s
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 32)
                .map_err(|_| Fault::api(813, ""))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    if len > 128 || bytes.len() != 4 + len * 2 {
        return Err(Fault::api(813, ""));
    }
    Ok(bytes[4..]
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect())
}
fn path(o: &Object) -> Result<Vec<u16>, Fault> {
    decode(&property(o, "\0location").text())
}
fn relative(root: &Object, child: &Object) -> Result<Vec<u16>, Fault> {
    let a = path(root)?;
    let b = path(child)?;
    let Some(b) = b.strip_prefix(a.as_slice()) else {
        return Err(Fault::api(813, ""));
    };
    if !matches!((property(root,"\0tree"), property(child,"\0tree")),
        (Value::Object(a),Value::Object(b)) if Rc::ptr_eq(&a,&b))
    {
        return Err(Fault::api(813, ""));
    }
    Ok(b.to_vec())
}
pub(super) fn location(args: &[Value]) -> Result<Value, Fault> {
    let code = match args {
        [Value::Object(root), Value::Object(node), ..] => encode(&relative(root, node)?),
        [v] => encode(&decode(&v.text())?),
        [] => encode(&[]),
        _ => return Err(Fault::api(7002, "")),
    };
    Ok(Value::Object(object([
        ("\0kind", string("NodeLocationInAncestorContainer")),
        ("\0typename", string("NodeLocationInAncestorContainer")),
        ("\0field", Value::String(code.into())),
        ("toString", Value::Native("format.toString".into())),
    ])))
}
pub(super) fn lookup_node(root: &Object, location: Option<&Value>) -> Result<Value, Fault> {
    let code = match location {
        Some(Value::Object(o)) => property(o, "\0field").text(),
        Some(v) => v.text(),
        None => return Err(Fault::api(7002, "")),
    };
    let mut node = root.clone();
    for index in decode(&code)? {
        let Value::Object(children) = property(&node, "childNodes") else {
            return Err(Fault::api(813, ""));
        };
        let Value::Object(next) = property(&children, &index.to_string()) else {
            return Err(Fault::api(813, ""));
        };
        node = next;
    }
    Ok(Value::Object(node))
}
pub(super) fn adjust_range(range: &Object, method: &str, args: &[Value]) -> Result<Value, Fault> {
    let Some(Value::Object(node)) = args.first() else {
        return Err(Fault::api(7002, ""));
    };
    let Value::Object(root) = property(range, "\0field") else {
        return Err(Fault::api(813, ""));
    };
    let path = relative(&root, node)?;
    let mut fields = range.borrow_mut();
    if method == "selectNode" {
        fields.insert("\0field".into(), Value::Object(node.clone()));
        fields.remove("\0start");
        fields.remove("\0end");
    } else {
        let mut offset = if matches!(method, "setStart" | "setEnd") {
            args.get(1).ok_or_else(|| Fault::api(7002, ""))?.number()? as i64
        } else {
            i64::from(*path.first().unwrap_or(&0))
        };
        if method == "setEndAfter" {
            offset += 1;
        }
        if offset < 0 || offset > 262144 {
            return Err(Fault::api(813, ""));
        }
        fields.insert(
            if method.starts_with("setStart") {
                "\0start".into()
            } else {
                "\0end".into()
            },
            Value::integer(offset),
        );
    }
    Ok(Value::Null)
}
// A script sees a new wrapper for a node returned by a traversal. The
// location and tree token identify the same underlying node across wrappers.
fn wrapper(value: Value) -> Value {
    match value {
        Value::Object(o) => Value::Object(Rc::new(RefCell::new(o.borrow().clone()))),
        v => v,
    }
}
pub(super) fn view(o: &Object, key: &str, value: Value) -> Value {
    if matches!(value, Value::Object(_))
        && (matches!(key, "firstChild" | "lastChild")
            || (key.as_bytes().first().is_some_and(u8::is_ascii_digit)
                && o.borrow()
                    .get("\0typename")
                    .is_some_and(|v| v.text() == "NodeList")))
    {
        if let Value::Object(node) = &value {
            if node.borrow().contains_key("\0tree") {
                return wrapper(value);
            }
        }
    }
    value
}
pub(super) fn node_member(o: &Object, key: &str) -> Option<Value> {
    let map = o.borrow();
    if matches!(key, "value" | "nodeValue") && map.contains_key("\0attr") {
        return Some(
            map.get("value")
                .map(super::picture::handle)
                .unwrap_or(Value::Null),
        );
    }
    if key == "valueOf"
        && (map.contains_key("\0attr")
            || map.contains_key("\0tree")
            || map.get("\0kind").is_some_and(|v| v.text() == "attributes"))
    {
        return Some(Value::Object(o.clone()));
    }
    if !matches!(key, "parentNode" | "previousSibling" | "nextSibling")
        || !map.contains_key("\0tree")
    {
        return None;
    }
    let Some(Value::NodeParent(parent)) = map.get("\0parent") else {
        return Some(Value::Null);
    };
    let parent = parent.upgrade()?;
    if key == "parentNode" {
        return Some(wrapper(Value::Object(parent)));
    }
    let i = *path(o).ok()?.last()?;
    let candidate = if key == "nextSibling" {
        i.checked_add(1)
    } else {
        i.checked_sub(1)
    }?;
    let Value::Object(siblings) = property(&parent, "childNodes") else {
        return Some(Value::Null);
    };
    Some(wrapper(property(&siblings, &candidate.to_string())))
}
fn paragraph_attrs(node: &Object, format: u16, indent: usize) {
    let style = ("paragraph-style", Value::integer(0));
    let fmt = ("paragraph-format", Value::integer(i64::from(format)));
    let paragraph = ("paragraph", Value::Null);
    if indent > 0 {
        set_attributes(
            node,
            [
                style,
                fmt,
                ("indent", Value::integer(indent as i64)),
                paragraph,
            ],
        );
    } else {
        set_attributes(node, [style, fmt, paragraph]);
    }
}
fn break_attrs(node: &Object, indent: usize, consecutive: bool) {
    let lines = ("line-count", Value::integer(i64::from(consecutive)));
    if indent > 0 {
        set_attributes(node, [("indent", Value::integer(indent as i64)), lines]);
    } else {
        set_attributes(node, [lines]);
    }
}
fn set_text(n: &Object, data: &str, html: &str) {
    let mut fields = n.borrow_mut();
    fields.insert("\0html".into(), string(html));
    fields.insert("data".into(), string(data));
    fields.insert("length".into(), Value::integer(data.chars().count() as i64));
}
fn set_attributes<const N: usize>(node: &Object, attrs: [(&str, Value); N]) {
    let Value::Object(items) = property(node, "attributes") else {
        return;
    };
    let mut map = items.borrow_mut();
    map.insert("length".into(), Value::integer(N as i64));
    for (i, (name, value)) in attrs.into_iter().enumerate() {
        let attr = attr_node(name, value);
        map.insert(i.to_string(), attr.clone());
        map.insert(format!("\0named:{name}"), attr);
    }
}
fn attr_node(name: &str, value: Value) -> Value {
    Value::Object(object([
        ("\0attr", Value::Bool(true)),
        ("\0typename", string("ScriptAttrNode")),
        ("nodeName", string(name)),
        ("name", string(name)),
        ("nodeType", Value::integer(2)),
        ("value", value),
    ]))
}
pub(super) fn named_attribute(o: &Object, name: &str) -> Option<Value> {
    o.borrow()
        .get(&format!("\0named:{name}"))
        .cloned()
        .map(wrapper)
}
fn install_children(node: &Object, children: Vec<Value>) {
    if children.is_empty() {
        return;
    }
    for child in &children {
        if let Value::Object(c) = child {
            c.borrow_mut()
                .insert("\0parent".into(), Value::NodeParent(Rc::downgrade(node)));
        }
    }
    let mut n = node.borrow_mut();
    n.insert("firstChild".into(), children[0].clone());
    n.insert("lastChild".into(), children.last().unwrap().clone());
    n.insert("childNodes".into(), indexed(children, "NodeList"));
}
fn child_path(base: &[u16], index: usize) -> Result<Vec<u16>, Fault> {
    if base.len() >= 128 {
        return Err(Fault::api(813, ""));
    }
    let mut pos = base.to_vec();
    pos.push(index.try_into().map_err(|_| Fault::api(813, ""))?);
    Ok(pos)
}
fn current_path<'a>(
    root: &'a mut Vec<Value>,
    open: &'a mut [(Vec<u16>, Vec<Value>, String)],
    path: &'a [u16],
) -> (&'a [u16], &'a mut Vec<Value>) {
    match open.last_mut() {
        Some((p, items, _)) => (p, items),
        None => (path, root),
    }
}
fn close_style(
    body: &mut [Value],
    open: &mut Vec<(Vec<u16>, Vec<Value>, String)>,
    events: &mut Vec<Value>,
) {
    if let Some((_, children, end)) = open.pop() {
        let target = open
            .last()
            .map_or(body as &[Value], |(_, items, _)| items.as_slice());
        if let Some(Value::Object(node)) = target.last() {
            install_children(node, children);
        }
        events.push(string(&end));
    }
}
fn set_font_attrs(n: &Object, flags: u32) {
    let Some(Value::Object(attrs)) = n.borrow().get("attributes").cloned() else {
        return;
    };
    let mut i = 0;
    for (bit, name) in ["bold", "italic", "underline", "strikeout"]
        .iter()
        .enumerate()
    {
        if flags & (1 << bit) != 0 {
            let v = attr_node(name, Value::Null);
            attrs
                .borrow_mut()
                .insert(format!("\0named:{name}"), v.clone());
            attrs.borrow_mut().insert(i.to_string(), v);
            i += 1;
        }
    }
    attrs
        .borrow_mut()
        .insert("length".into(), Value::integer(i));
}
struct Tree {
    identity: Object,
    count: usize,
}
impl Tree {
    fn new() -> Self {
        Self {
            identity: object([]),
            count: 0,
        }
    }
    fn node(
        &mut self,
        name: &str,
        path: &[u16],
        field: Value,
        children: Vec<Value>,
    ) -> Result<Object, Fault> {
        self.count += 1;
        if self.count > 65535 {
            return Err("Format DOM node limit".into());
        }
        let attrs = object([
            ("\0kind", string("attributes")),
            ("\0typename", string("AttributesList")),
            ("getNamedItem", Value::Native("format.getNamedItem".into())),
            ("\0field", field.clone()),
        ]);
        let node = object([
            ("\0kind", string("node")),
            (
                "\0typename",
                string(if name == "text" {
                    "CharDataNode"
                } else {
                    "Node"
                }),
            ),
            ("\0tree", Value::Object(self.identity.clone())),
            ("\0location", Value::String(encode(path).into())),
            ("\0field", field),
            ("nodeName", string(name)),
            (
                "nodeType",
                Value::integer(if name == "text" { 3 } else { 1 }),
            ),
            ("attributes", Value::Object(attrs)),
            (
                "nodeByLocation",
                Value::Native("format.nodeByLocation".into()),
            ),
            ("createRange", Value::Native("format.createRange".into())),
        ]);
        install_children(&node, children);
        if name == "text" {
            node.borrow_mut().remove("attributes");
        }
        Ok(node)
    }
    // The binary rich field has the same location grammar as a generated
    // field. A cell is itself a container of text objects, so child indices
    // must remain local to their immediate parent.
    fn stored(
        &mut self,
        items: &[crate::rich_text::Item],
        bytes: &[u8],
        scope: u32,
        parent: &[u16],
    ) -> Result<Vec<Value>, Fault> {
        use crate::rich_text::Item;
        let mut result = Vec::with_capacity(items.len());
        for (i, part) in items.iter().enumerate() {
            let pos = child_path(parent, i)?;
            let n = match part {
                Item::Inline { text, pictures } => {
                    self.stored_paragraph(&pos, text, bytes, pictures)?
                }
                Item::Text { .. } => self.stored_paragraph(&pos, part, bytes, &[])?,
                Item::ObjectList { .. } => {
                    let Value::ReadOnlyObject(list) = super::report_text::item(part, bytes, scope)?
                    else {
                        return Err(Fault::api(7002, ""));
                    };
                    self.node("list", &pos, property(&list, "List"), vec![])?
                }
                Item::Picture { .. } => self.picture(&pos, part, false)?,
                Item::Table { rows, children, .. } => {
                    let mut rr = Vec::new();
                    let mut cursor = 0usize;
                    let width = rows.first().map_or(0, |r| {
                        r.cells.iter().map(|c| usize::from(c.width)).sum::<usize>()
                    });
                    let mut boundaries = std::collections::BTreeSet::new();
                    for row in rows {
                        let mut x = 0usize;
                        for cell in &row.cells {
                            x += usize::from(cell.width);
                            boundaries.insert(x);
                        }
                    }
                    let boundaries: Vec<_> = boundaries.into_iter().collect();
                    for (ri, row) in rows.iter().enumerate() {
                        let r = child_path(&pos, ri)?;
                        let mut cells = Vec::new();
                        let mut end = 0usize;
                        let mut column = 0;
                        for (j, cell) in row.cells.iter().enumerate() {
                            let c = child_path(&r, j)?;
                            let finish = cursor
                                .checked_add(cell.count)
                                .ok_or("Table range overflow")?;
                            let slice =
                                children.get(cursor..finish).ok_or("Missing cell content")?;
                            let parts = self.stored(slice, bytes, scope, &c)?;
                            let td = self.node("table-cell", &c, Value::Null, parts)?;
                            set_attributes(
                                &td,
                                [
                                    ("text-object-count", Value::integer(cell.count as i64)),
                                    ("table-cell", Value::Null),
                                ],
                            );
                            cursor = finish;
                            end += usize::from(cell.width);
                            let next = if j + 1 == row.cells.len() {
                                boundaries.len()
                            } else {
                                boundaries.partition_point(|v| *v <= end)
                            };
                            let span = next.saturating_sub(column).max(1);
                            column = next;
                            let colspan = if span > 1 {
                                format!(" colspan={span}")
                            } else {
                                String::new()
                            };
                            let percent = if width == 0 {
                                92 / row.cells.len().max(1)
                            } else {
                                92 * usize::from(cell.width) / width
                            };
                            let mut borders = String::new();
                            for (bit, side) in ["top", "left", "bottom", "right"].iter().enumerate()
                            {
                                let line = if cell.borders & (1 << bit) != 0 {
                                    "solid"
                                } else {
                                    "none"
                                };
                                borders.push_str(&format!("border-{side}: 1px {line} black; "));
                            }
                            td.borrow_mut().insert(
                                "\0begin".into(),
                                string(&format!(
                                    "<TD width={percent}%{colspan} valign=top style=\"{borders}\">"
                                )),
                            );
                            td.borrow_mut().insert(
                                "\0end".into(),
                                string(
                                    if slice.iter().all(|item| {
                                        matches!(
                                            item,
                                            crate::rich_text::Item::Text { length: 0, .. }
                                        )
                                    }) {
                                        "&nbsp;</TD>"
                                    } else {
                                        "</TD>"
                                    },
                                ),
                            );
                            cells.push(Value::Object(td));
                        }
                        let tr = self.node("table-row", &r, Value::Null, cells)?;
                        set_attributes(
                            &tr,
                            [
                                ("row-margin", Value::integer(i64::from(row.margin))),
                                ("row-gap", Value::integer(i64::from(row.padding))),
                                ("table-row", Value::Null),
                            ],
                        );
                        tr.borrow_mut()
                            .insert("\0begin".into(), string("\r\n<TR>\r\n"));
                        tr.borrow_mut().insert("\0end".into(), string("</TR>"));
                        rr.push(Value::Object(tr));
                    }
                    if cursor != children.len() {
                        return Err("Unassigned table content".into());
                    }
                    let tab = self.node("table", &pos, Value::Null, rr)?;
                    let padding = rows.first().map_or(0, |row| row.padding);
                    set_attributes(&tab, [("paragraph", Value::Null), ("table", Value::Null)]);
                    tab.borrow_mut().insert("\0begin".into(),string(&format!("\r\n<P class=\"formattext\"><TABLE width=92% cellpadding={padding} rowpadding={padding}>\r\n")));
                    tab.borrow_mut()
                        .insert("\0end".into(), string("</TABLE></P>"));
                    tab
                }
            };
            result.push(Value::Object(n));
        }
        Ok(result)
    }
    fn picture(
        &mut self,
        pos: &[u16],
        part: &crate::rich_text::Item,
        inline: bool,
    ) -> Result<Object, Fault> {
        let crate::rich_text::Item::Picture { flags, .. } = part else {
            return Err(Fault::api(7002, ""));
        };
        let Value::ReadOnlyObject(pic) = super::picture::object(part)? else {
            return Err(Fault::api(7002, ""));
        };
        let image = property(&pic, "Image");
        let n = self.node("picture", pos, image.clone(), vec![])?;
        set_attributes(
            &n,
            [
                ("paragraph-format", Value::integer(i64::from(*flags))),
                ("paragraph", Value::Null),
                ("image", image),
            ],
        );
        n.borrow_mut()
            .insert("\0inline".into(), Value::Bool(inline));
        n.borrow_mut()
            .insert("\0center".into(), Value::Bool(flags & 3 == 2));
        Ok(n)
    }
    fn stored_paragraph(
        &mut self,
        path: &[u16],
        text: &crate::rich_text::Item,
        bytes: &[u8],
        pictures: &[(usize, std::sync::Arc<crate::rich_text::Item>)],
    ) -> Result<Object, Fault> {
        let crate::rich_text::Item::Text {
            format,
            start,
            length,
            styles,
            ..
        } = text
        else {
            return Err(Fault::api(7002, ""));
        };
        let s = bytes
            .get(*start..*start + *length)
            .ok_or("Missing paragraph")?;
        let mut body = Vec::<Value>::new();
        let mut events = Vec::<Value>::new();
        let mut open = Vec::<(Vec<u16>, Vec<Value>, String)>::new();
        let mut style = 0usize;
        let mut at = 0usize;
        for (end, token) in s
            .iter()
            .copied()
            .enumerate()
            .chain(std::iter::once((s.len(), 255)))
        {
            if end != s.len() && !matches!(token, 0 | 1 | 10 | 13) {
                continue;
            }
            if at < end {
                let data = crate::db::decode(&s[at..end]);
                let mut html = crate::rich_text::fragment(&data);
                if (at == 0 || s[at - 1] == 10) && html.starts_with(' ') {
                    html.replace_range(..1, "&nbsp;");
                }
                let (base, items) = current_path(&mut body, &mut open, path);
                let n = self.node("text", &child_path(base, items.len())?, Value::Null, vec![])?;
                set_text(&n, &data, &html);
                items.push(Value::Object(n.clone()));
                events.push(Value::Object(n));
            }
            if end == s.len() {
                break;
            }
            at = end + 1;
            match token {
                0 => {
                    let (base, items) = current_path(&mut body, &mut open, path);
                    let pos = child_path(base, items.len())?;
                    let flags = styles.get(style).copied().unwrap_or(1);
                    let image = pictures.iter().find(|(which, _)| *which == style);
                    style += 1;
                    if let Some((_, img)) = image {
                        let n = self.picture(&pos, img, true)?;
                        events.push(Value::Object(n.clone()));
                        items.push(Value::Object(n));
                    } else {
                        if pos.len() >= 128 {
                            return Err("Excessive font nesting".into());
                        }
                        let mut end = String::new();
                        let mut begin = String::new();
                        for (bit, label) in ["B", "I", "U", "STRIKE"].iter().enumerate() {
                            if flags & (1 << bit) != 0 {
                                begin.push_str(&format!("<{label}>"));
                                end.insert_str(0, &format!("</{label}>"));
                            }
                        }
                        let n = self.node("font-attributes", &pos, Value::Null, vec![])?;
                        set_font_attrs(&n, flags);
                        items.push(Value::Object(n));
                        events.push(string(&begin));
                        open.push((pos, vec![], end));
                    }
                }
                1 => close_style(&mut body, &mut open, &mut events),
                10 | 13 => {
                    let (base, items) = current_path(&mut body, &mut open, path);
                    let n = self.node(
                        if token == 10 { "new-line" } else { "text" },
                        &child_path(base, items.len())?,
                        Value::Null,
                        vec![],
                    )?;
                    if token == 10 {
                        events.push(string("<BR>"));
                    }
                    items.push(Value::Object(n));
                }
                _ => {}
            }
        }
        while !open.is_empty() {
            close_style(&mut body, &mut open, &mut events);
        }
        let n = self.node("paragraph", path, Value::Null, body)?;
        paragraph_attrs(&n, *format, 0);
        n.borrow_mut()
            .insert("\0format".into(), Value::integer(i64::from(*format)));
        n.borrow_mut()
            .insert("\0events".into(), indexed(events, "Array"));
        Ok(n)
    }
    // InsertText hands the parser an unformatted byte stream. Initial spaces
    // are indentation rather than text nodes. CR is one character-data node
    // and LF is a structural break, even at the end of the paragraph.
    fn plain_paragraph(&mut self, index: u16, fmt: u16, text: &str) -> Result<Value, Fault> {
        let mut children = Vec::new();
        let mut markup = String::new();
        let mut previous_break = false;
        let mut initial = 0;
        for (line_index, line) in text.split('\n').enumerate() {
            let body = line.trim_start_matches(' ');
            let indent = line.len() - body.len();
            if line_index == 0 {
                initial = indent;
            } else {
                let br = self.node(
                    "new-line",
                    &child_path(&[index], children.len())?,
                    Value::Null,
                    vec![],
                )?;
                break_attrs(&br, indent, line_index > 1 && previous_break);
                children.push(Value::Object(br));
                markup.push_str("<BR>");
            }
            // On the first line break only, a missing explicit indent leaves
            // the writer's initial paragraph indent in effect.
            let padding = if line_index == 1 && indent == 0 {
                initial
            } else {
                indent
            };
            for _ in 0..padding {
                markup.push_str("&nbsp;");
            }
            let prev_empty = previous_break;
            previous_break = body.is_empty();
            let mut leading = true;
            for (column, chunk) in body.split_inclusive('\r').enumerate() {
                let run = chunk.trim_end_matches('\r');
                if !run.is_empty() {
                    let html = crate::rich_text::fragment(run);
                    let n = self.node(
                        "text",
                        &child_path(&[index], children.len())?,
                        Value::Null,
                        vec![],
                    )?;
                    set_text(&n, run, &html);
                    children.push(Value::Object(n));
                    markup.push_str(&html);
                }
                if run.len() != chunk.len() {
                    // The first CR token in an otherwise unconsumed run
                    // reports data from the physical buffer before trimming
                    // the initial indent or advancing over the preceding LF.
                    let data = if leading
                        && run.is_empty()
                        && initial != 0
                        && (line_index == 0 && column < 2
                            || line_index == 1 && prev_empty && column == 0)
                    {
                        " "
                    } else if leading && run.is_empty() && line_index != 0 && column == 0 {
                        "\n"
                    } else {
                        "\r"
                    };
                    let n = self.node(
                        "text",
                        &child_path(&[index], children.len())?,
                        Value::Null,
                        vec![],
                    )?;
                    set_text(&n, data, data);
                    children.push(Value::Object(n));
                    markup.push_str(data);
                }
                leading &= run.is_empty();
            }
        }
        let node = self.node("paragraph", &[index], Value::Null, children)?;
        paragraph_attrs(&node, fmt, initial);
        node.borrow_mut()
            .insert("\0format".into(), Value::integer(i64::from(fmt)));
        node.borrow_mut().insert(
            "\0events".into(),
            indexed(vec![Value::String(markup.into())], "Array"),
        );
        Ok(Value::Object(node))
    }
    fn paragraph(&mut self, index: u16, part: &Object) -> Result<Value, Fault> {
        let map = part.borrow();
        let fmt = map
            .get("Format")
            .map(Value::number)
            .transpose()?
            .unwrap_or_default() as u16;
        let mut children = Vec::new();
        let mut events = Vec::new();
        let mut fonts = 0usize;
        let mut previous = "";
        let declared_line_start =
            !map.contains_key("\0runs") || map.get("\0line_start").is_some_and(Value::truth);
        let mut initial_indent = 0;
        let mut break_node: Option<Object> = None;
        let mut last_blank = false;
        let mut font_flags = 0u32;
        let mut styled = Vec::new();
        let script_text = !map.contains_key("\0runs");
        if script_text && !map.contains_key("\0font_ranges") {
            if let Some(text) = map.get("Text") {
                return self.plain_paragraph(
                    index,
                    fmt,
                    &super::report_document::text_value(text)?,
                );
            }
        }
        let mut push =
            |fonts: usize, label: &'static str, field: Value, html: &str| -> Result<(), Fault> {
                // A newline carries the indentation up to its first text node.
                // Blank lines are independent nodes even when no text follows.
                let mut html = html;
                if label == "text"
                    && (previous == "new-line" || (previous.is_empty() && declared_line_start))
                {
                    let mut indent = 0;
                    while let Some(rest) = html
                        .strip_prefix("&nbsp;")
                        .or_else(|| html.strip_prefix(' '))
                    {
                        indent += 1;
                        html = rest;
                    }
                    if indent != 0 {
                        if let Some(n) = &break_node {
                            break_attrs(n, indent, last_blank);
                        } else {
                            initial_indent = indent;
                        }
                        events.push(string(&"&nbsp;".repeat(indent)));
                        if html.is_empty() {
                            return Ok(());
                        }
                    }
                }
                let in_font = fonts != 0 || label == "font-end";
                if in_font && matches!(label, "hyperlink" | "raw" | "font-end") {
                    let span = self.node(
                        "font-attributes",
                        &child_path(&[index], children.len())?,
                        Value::Null,
                        std::mem::take(&mut styled),
                    )?;
                    set_font_attrs(&span, font_flags);
                    children.push(Value::Object(span));
                }
                if label == "font-attributes" {
                    font_flags = field.number()? as u32;
                    events.push(string(html));
                } else if label == "font-end" {
                    events.push(string(html));
                } else {
                    let embedded = in_font && !matches!(label, "hyperlink" | "raw");
                    let mut path = child_path(&[index], children.len())?;
                    if embedded {
                        path = child_path(&path, styled.len())?;
                    }
                    let mut inner = Vec::new();
                    if matches!(label, "hyperlink" | "raw") {
                        let n = self.node("text", &child_path(&path, 0)?, Value::Null, vec![])?;
                        if label == "raw" {
                            set_text(&n, html, html);
                        } else {
                            set_text(&n, &text_data(html), html);
                        }
                        inner.push(Value::Object(n));
                    }
                    let child = self.node(label, &path, field.clone(), inner)?;
                    child.borrow_mut().insert("\0html".into(), string(html));
                    match label {
                        "new-line" => {
                            last_blank = previous == "new-line";
                            break_attrs(&child, 0, last_blank);
                            break_node = Some(child.clone());
                        }
                        "hyperlink" => set_attributes(
                            &child,
                            [("object-identifier", field), ("text-position", Value::Null)],
                        ),
                        "raw" => set_attributes(&child, [("text-position", Value::Null)]),
                        "text" => set_text(&child, &text_data(html), html),
                        _ => {}
                    }
                    events.push(Value::Object(child.clone()));
                    if embedded {
                        styled.push(Value::Object(child));
                    } else {
                        children.push(Value::Object(child));
                    }
                }
                previous = label;
                Ok(())
            };
        let mut runs = if let Some(value) = map.get("\0runs") {
            items(value.clone())?
        } else if let Some(text) = map.get("Text") {
            let source = super::report_document::text_value(text)?;
            let html = if map.contains_key("\0font_ranges") {
                super::report_cells::formatted_text(&source, map.get("\0font_ranges"))?
            } else {
                crate::rich_text::fragment(&source)
            };
            vec![Value::String(html.into())]
        } else if let Some(html) = map.get("\0html") {
            vec![html.clone()]
        } else {
            vec![]
        };
        // Paragraph breaks implied by an object boundary are not separate
        // inline newline nodes. Preserve actual blank lines inside the run.
        if let Some(Value::String(last)) = runs.last_mut() {
            let s = last.borrow().clone();
            if let Some(trimmed) = s.strip_suffix("<BR>\n").or_else(|| s.strip_suffix("<BR>")) {
                *last = trimmed.into();
            }
        }
        let mut line_start = declared_line_start;
        let mut after_font = false;
        for run in runs.drain(..) {
            match run {
                Value::Object(o) if o.borrow().contains_key("\0raw_text") => {
                    push(
                        fonts,
                        "raw",
                        Value::Null,
                        &property(&o, "\0raw_text").text(),
                    )?;
                    line_start = false;
                }
                Value::Object(o) if o.borrow().contains_key("\0id") => {
                    line_start = false;
                    push(
                        fonts,
                        "hyperlink",
                        property(&o, "\0id"),
                        &property(&o, "\0label").text(),
                    )?;
                }
                Value::Object(o) => {
                    let markup = property(&o, "\0font").text();
                    after_font = !property(&o, "\0start").truth();
                    if property(&o, "\0start").truth() {
                        push(fonts, "font-attributes", property(&o, "\0flags"), &markup)?;
                        fonts += 1;
                    } else {
                        fonts = fonts.saturating_sub(1);
                        push(fonts, "font-end", Value::Null, &markup)?;
                    }
                }
                Value::String(s) => {
                    let s = s.borrow();
                    let s = s
                        .replace("\r\n", "\n")
                        .replace("<BR>\n", "<BR>")
                        .replace('\n', "<BR>");
                    for (i, chunk) in s.split("<BR>").enumerate() {
                        if i > 0 {
                            push(fonts, "new-line", Value::Null, "<BR>")?;
                        }
                        let text = if i > 0 {
                            chunk.strip_prefix('\n').unwrap_or(chunk)
                        } else {
                            chunk
                        };
                        if i > 0 {
                            line_start = true;
                        }
                        if !text.is_empty() {
                            if (line_start
                                || (!after_font && script_text && text.trim().is_empty()))
                                && text.starts_with(' ')
                            {
                                push(fonts, "text", Value::Null, &format!("&nbsp;{}", &text[1..]))?;
                            } else {
                                push(fonts, "text", Value::Null, text)?;
                            }
                            line_start = false;
                            after_font = false;
                        }
                    }
                }
                _ => return Err("Invalid text object".into()),
            }
        }
        if !styled.is_empty() {
            let span = self.node(
                "font-attributes",
                &[index, children.len() as u16],
                Value::Null,
                styled,
            )?;
            children.push(Value::Object(span));
        }
        let node = self.node("paragraph", &[index], Value::Null, children)?;
        paragraph_attrs(&node, fmt, initial_indent);
        node.borrow_mut()
            .insert("\0format".into(), Value::integer(i64::from(fmt)));
        node.borrow_mut()
            .insert("\0events".into(), indexed(events, "Array"));
        Ok(Value::Object(node))
    }
}

impl Runtime<'_> {
    pub(super) fn form_root(&mut self, value: &Value) -> Result<Value, Fault> {
        let mut tree = Tree::new();
        let (name, field) = match value {
            Value::Object(o) if property(o, "\0kind").text() == "Abstract" => {
                ("abstract", property(o, "\0field"))
            }
            _ => ("text-field", value.clone()),
        };
        let mut children = Vec::new();
        match &field {
            Value::RichField(t) => {
                let parts = t.borrow().parts()?;
                for (index, part) in parts.into_iter().enumerate() {
                    self.tick()?;
                    let index = u16::try_from(index).map_err(|_| "Too many text objects")?;
                    let list = property(&part, "List");
                    if !matches!(list, Value::Null) {
                        let list = self.form_list_value(list)?;
                        children.push(Value::Object(tree.node("list", &[index], list, vec![])?));
                    } else {
                        children.push(tree.paragraph(index, &part)?);
                    }
                }
            }
            Value::StoredField(f) => {
                let bytes = crate::document::bytes(f.data())?;
                if crate::document::has_rtf_header(bytes) {
                    return Err("Literal RTF requires a renderer".into());
                }
                children = tree.stored(f.text_items()?, bytes, f.scope, &[])?;
            }
            Value::Null => {}
            _ => return Err("Expected a formatted field".into()),
        }
        let len = children.len();
        let root = tree.node(name, &[], field, children)?;
        set_attributes(
            &root,
            [
                ("context-count", Value::integer(0)),
                ("text-object-count", Value::integer(len as i64)),
                (name, Value::Null),
            ],
        );
        Ok(Value::Object(root))
    }
    fn render_picture(
        &mut self,
        o: &Object,
        writer: Option<&Object>,
        parser: Option<&Object>,
    ) -> Result<String, Fault> {
        let Some(w) = writer else {
            return Ok("<IMG>".into());
        };
        let callback = property(w, "\0setPictureConverter");
        if !matches!(callback, Value::Function(_)) {
            return Ok(String::new());
        }
        if let Some(p) = parser {
            p.borrow_mut()
                .insert("currentNode".into(), Value::Object(o.clone()));
        }
        let address = self.call_host(
            callback,
            vec![],
            Some(Value::Object(w.clone())),
            "setPictureConverter".into(),
        )?;
        let Value::String(link) = address else {
            return Ok(String::new());
        };
        let Value::ReadOnlyObject(image) = property(o, "\0field") else {
            return Err(Fault::api(7002, ""));
        };
        let h = property(&image, "Height").number()? as u16;
        let w = property(&image, "Width").number()? as u16;
        let img = format!(
            "<IMG border=\"0\" src=\"{}\" height={h} width={w}>",
            link.borrow().as_str()
        );
        Ok(if property(o, "\0inline").truth() {
            img
        } else if property(o, "\0center").truth() {
            format!("<BR><center>{img}</center><BR>")
        } else {
            format!("<BR>{img}<BR>")
        })
    }
    fn print_fragment(&mut self, writer: &Object, s: &str) -> Result<(), Fault> {
        if s.is_empty() {
            return Ok(());
        }
        let stream = property(writer, "\0field");
        if matches!(stream, Value::Null | Value::HttpOutput) {
            return self.write(s);
        }
        let print = self.member_for_call(stream.clone(), "Print".into())?;
        self.call_host(print, vec![string(s)], Some(stream), "Print".into())?;
        Ok(())
    }
    pub(super) fn form_plain(&mut self, node: &Value) -> Result<String, Fault> {
        self.render_nodes(node, None, None, None)
    }
    pub(super) fn emit_form(
        &mut self,
        root: &Value,
        writer: &Object,
        parser: Option<&Object>,
        range: Option<&Object>,
    ) -> Result<(), Fault> {
        let previous = parser.and_then(|p| p.borrow_mut().remove("currentNode"));
        let result = self.render_nodes(root, Some(writer), parser, range);
        if let Some(parser) = parser {
            let mut fields = parser.borrow_mut();
            if let Some(previous) = previous {
                fields.insert("currentNode".into(), previous);
            } else {
                fields.remove("currentNode");
            }
        }
        self.print_fragment(writer, &result?)
    }
    fn render_nodes(
        &mut self,
        root: &Value,
        writer: Option<&Object>,
        parser: Option<&Object>,
        range: Option<&Object>,
    ) -> Result<String, Fault> {
        let Value::Object(root) = root else {
            return Err(Fault::api(813, ""));
        };
        let mut out = String::new();
        let bounds = |key: &str, default: usize| -> Result<usize, Fault> {
            let Some(range) = range else {
                return Ok(default);
            };
            Ok(range
                .borrow()
                .get(key)
                .map(Value::number)
                .transpose()?
                .map_or(default, |n| n as usize))
        };
        let nodes = if matches!(
            property(root, "nodeName").text().as_str(),
            "text-field" | "abstract"
        ) {
            items(property(root, "childNodes"))?
        } else {
            vec![Value::Object(root.clone())]
        };
        let start = bounds("\0start", 0)?;
        let end = bounds("\0end", nodes.len())?;
        for node in nodes.get(start..end).ok_or_else(|| Fault::api(813, ""))? {
            self.tick()?;
            let Value::Object(o) = node else {
                return Err(Fault::api(813, ""));
            };
            if let Value::String(begin) = property(o, "\0begin") {
                out.push_str(&begin.borrow());
                for child in items(property(o, "childNodes"))? {
                    out.push_str(&self.render_nodes(&child, writer, parser, None)?);
                }
                out.push_str(&property(o, "\0end").text());
                continue;
            }
            if property(o, "nodeName").text() == "picture" {
                out.push_str(&self.render_picture(o, writer, parser)?);
                continue;
            }
            if property(o, "nodeName").text() == "list" {
                if let Some(w) = writer {
                    if let callback @ Value::Function(_) = property(w, "\0setListConverter") {
                        let list = self.copy_form_list(property(o, "\0field"))?;
                        self.print_fragment(w, &out)?;
                        out.clear();
                        if let Some(p) = parser {
                            p.borrow_mut().insert("currentNode".into(), node.clone());
                        }
                        self.call_host(
                            callback,
                            vec![list],
                            Some(Value::Object(w.clone())),
                            "setListConverter".into(),
                        )?;
                    }
                }
                continue;
            }
            let format = property(o, "\0format").number()? as u16;
            let align =
                ["", " align=right", " align=center", " align=justify"][(format & 3) as usize];
            let header = format & 0x4000 != 0;
            let aligned = !header && format & 0x8000 != 0;
            let tag = if header { "H3" } else { "P" };
            out.push_str(&format!("\r\n<{tag}{align}>"));
            if aligned {
                out.push_str("<FONT class=alignedPre><NOBR>");
            }
            out.push_str("\r\n");
            for event in items(property(o, "\0events"))? {
                if let Value::String(s) = event {
                    out.push_str(&s.borrow());
                    continue;
                }
                let Value::Object(ref child) = event else {
                    return Err(Fault::api(813, ""));
                };
                if property(child, "nodeName").text() == "picture" {
                    out.push_str(&self.render_picture(child, writer, parser)?);
                    continue;
                }
                let html = property(child, "\0html").text();
                if let Some(w) =
                    writer.filter(|_| property(child, "nodeName").text() == "hyperlink")
                {
                    if let callback @ Value::Function(_) = property(w, "\0setHyperlinkConverter") {
                        if let Some(p) = parser {
                            p.borrow_mut().insert("currentNode".into(), event.clone());
                        }
                        let address = self.call_host(
                            callback,
                            vec![property(child, "\0field")],
                            Some(Value::Object(w.clone())),
                            "setHyperlinkConverter".into(),
                        )?;
                        if let Value::String(link) = address {
                            let link = link.borrow();
                            if !link.is_empty() {
                                out.push_str("<A HREF=\"");
                                out.push_str(&link);
                                out.push_str("\">");
                                out.push_str(&html);
                                out.push_str("</A>");
                                continue;
                            }
                        }
                    }
                }
                out.push_str(&html);
            }
            if aligned {
                out.push_str("</NOBR></FONT>");
            }
            out.push_str("<BR>");
            if header {
                out.push_str("</H3>");
            }
        }
        if let Value::StoredField(field) = property(root, "\0field") {
            if let Some(pattern) = self
                .context_marks
                .get(&(field.scope, field.oid, field.index))
            {
                return Ok(super::context_mark::highlight(&out, pattern)?.0);
            }
        }
        if let Value::RichField(text) = property(root, "\0field") {
            if let Some((_, pattern)) = self.rich_context_marks.get(&(Rc::as_ptr(&text) as usize)) {
                return Ok(super::context_mark::highlight(&out, pattern)?.0);
            }
        }
        Ok(out)
    }
}
