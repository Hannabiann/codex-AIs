//! MSXML automation over a statically linked XSLT 1.0 engine.
//! A compiled stylesheet has its own lock; no XML movement lock or KS/DB lock
//! is held during a transformation. External reads use the runtime file policy.
use super::*;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::{Mutex, Once};
#[path = "xml_xslt_nodes.rs"]
mod param_nodes;

// Automation strings cross the historical KS Windows-1251 boundary. Keep
// Unicode in the DOM; only a string returned to KS uses this conversion.
fn ks_text(text: String) -> String {
    if !encoding_rs::WINDOWS_1251.encode(&text).2 { return text; }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let mut bytes = [0; 4];
        if encoding_rs::WINDOWS_1251.encode(c.encode_utf8(&mut bytes)).2 {
            for _ in 0..c.len_utf16() { out.push('?'); }
        } else { out.push(c); }
    }
    out
}

#[repr(C)]
struct Run {
    user: *mut c_void,
    cancelled: extern "C" fn(*mut c_void) -> c_int,
    load: extern "C" fn(*mut c_void, *const c_char, c_int) -> *mut c_char,
    free_text: extern "C" fn(*mut c_char),
    allow_scripts: c_int,
    error: [c_char; 8192],
}
#[repr(C)]
struct NativeParam {
    name: *const c_char,
    uri: *const c_char,
    value: *const c_char,
    string_value: c_int,
    nodes: *const param_nodes::NativeNode,
    node_count: c_int,
}
unsafe extern "C" {
    fn cx_initialize();
    fn cx_compile(text: *const c_char, base: *const c_char, run: *mut Run) -> *mut c_void;
    fn cx_free_style(style: *mut c_void);
    fn cx_free_result(result: *mut c_void);
    fn cx_transform(
        style: *mut c_void,
        input: *const c_char,
        base: *const c_char,
        node_path: *const c_char,
        params: *const NativeParam,
        count: c_int,
        documents: *const param_nodes::NativeDocument,
        document_count: c_int,
        mode: *const c_char,
        mode_uri: *const c_char,
        run: *mut Run,
        output: *mut *mut u8,
        length: *mut c_int,
        method: *mut c_int,
    ) -> c_int;
}
struct OwnedStyle(*mut c_void);
// The stylesheet owns all C allocations and is only accessed under its mutex.
// Calls use independent parser/transform contexts and thread-local callbacks.
unsafe impl Send for OwnedStyle {}
impl Drop for OwnedStyle {
    fn drop(&mut self) {
        unsafe { cx_free_style(self.0) }
    }
}
pub(super) struct Compiled {
    style: Mutex<OwnedStyle>,
    allow_document: bool,
    _frozen: Option<dom::FrozenTree>,
}
#[derive(Default)]
pub(in crate::ks::runtime) struct Template {
    source: Option<Handle>,
    compiled: Option<Arc<Compiled>>,
    pub(super) legacy_null: bool,
}
impl Template {
    pub(super) fn new(legacy_null: bool) -> Self {
        Self {
            legacy_null,
            ..Self::default()
        }
    }
}
#[derive(Clone)]
struct Parameter {
    name: String,
    uri: String,
    value: String,
    string_value: bool,
    nodes: Option<Vec<Handle>>,
}
pub(in crate::ks::runtime) struct Processor {
    owner: Handle,
    compiled: Arc<Compiled>,
    input: Option<Handle>,
    input_name: Option<String>,
    target: Option<Handle>,
    output: String,
    params: Vec<Parameter>,
    mode: String,
    mode_uri: String,
    ready: bool,
    legacy_null: bool,
}
struct Snapshot {
    xml: String,
    base: String,
    node_path: String,
    resolve: bool,
    allow_document: bool,
    tree_key: usize,
    allow_scripts: bool,
}
struct Transformed {
    text: String,
    method: i32,
}
fn c(s: &str) -> Result<CString, Fault> {
    CString::new(s).map_err(|_| dom::error("XSLT value contains NUL"))
}
fn valid_name(s: &str) -> bool {
    // Use the same XML Name rules as DOM parsing, without injecting markup.
    if s.is_empty()
        || s.contains(':')
        || s.chars()
            .any(|c| c.is_whitespace() || matches!(c, '<' | '>' | '/' | '=' | '\'' | '"' | '&'))
    {
        return false;
    }
    super::parse(&format!("<{s}/>")).is_ok()
}
fn wrap(o: XmlObject) -> Value {
    Value::Xml(Arc::new(crate::ks::shared_cell::Cell::new(o)))
}
fn snapshot(object: &Handle) -> Result<Snapshot, Fault> {
    let _guard = dom::read_guard();
    snapshot_locked(object)
}
fn snapshot_locked(object: &Handle) -> Result<Snapshot, Fault> {
    let n = dom::context(object).ok_or_else(|| dom::error("XML document or element expected"))?;
    let (base, resolve, allow_document, allow_scripts) = match &*n.owner.borrow() {
        XmlObject::Document(d) => (
            d.source_path.clone().unwrap_or_default(),
            d.resolve_externals,
            d.allow_document_function,
            d.allow_xslt_script,
        ),
        _ => (String::new(), false, false, false),
    };
    let t = n.tree.borrow();
    let root = t.doc.root();
    let mut at = n.id;
    let mut path = Vec::new();
    if at != root && t.doc.element_name(at).is_none() {
        return Err(dom::error("XSLT input must be a document or element"));
    }
    while at != root {
        let Some(parent) = t.doc.parent(at) else {
            return Ok(Snapshot {
                xml: t.xml(n.id, false),
                base,
                node_path: "/*[1]".into(),
                resolve,
                allow_document,
                tree_key: 0,
                allow_scripts,
            });
        };
        let pos = t
            .doc
            .children(parent)
            .iter()
            .filter(|x| t.doc.element_name(**x).is_some())
            .position(|x| *x == at)
            .ok_or_else(|| dom::error("XSLT input node is detached"))?;
        path.push(format!("/*[{}]", pos + 1));
        at = parent;
    }
    path.reverse();
    Ok(Snapshot {
        xml: t.xslt_xml(),
        base,
        node_path: path.concat(),
        resolve,
        allow_document,
        tree_key: Arc::as_ptr(&n.tree) as usize,
        allow_scripts,
    })
}
pub(super) fn file_base(rt: &Runtime, name: &str) -> String {
    let p = std::path::PathBuf::from(name.replace('\\', "/"));
    let p = if p.is_absolute() {
        p
    } else {
        std::path::Path::new(rt.data_root.as_deref().unwrap_or(".")).join(p)
    };
    p.to_string_lossy().replace('\\', "/")
}
pub(super) fn local_name(uri: &str) -> Result<String, Fault> {
    let path = if let Some(s) = uri.strip_prefix("file://") {
        if let Some(s) = s.strip_prefix("localhost/") {
            format!("/{s}")
        } else if s.starts_with('/') {
            s.to_owned()
        } else {
            return Err(dom::error("XSLT network file URLs are unavailable"));
        }
    } else {
        if uri.contains("://") || uri.starts_with("//") || uri.starts_with("\\\\") {
            return Err(dom::error("XSLT network resources are unavailable"));
        }
        uri.to_owned()
    };
    let bytes = path.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
                .ok_or_else(|| dom::error("Invalid XSLT resource URL"))?;
            out.push(h);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let mut path = String::from_utf8(out).map_err(dom::error)?;
    if cfg!(windows) && path.starts_with('/') && path.as_bytes().get(2) == Some(&b':') {
        path.remove(0);
    }
    Ok(path)
}
struct CallbackState<'a, 'db> {
    runtime: &'a mut Runtime<'db>,
    error: Option<String>,
    resolve: bool,
    allow_document: bool,
}
extern "C" fn cancelled(_: *mut c_void) -> c_int {
    crate::execution::cancelled() as c_int
}
extern "C" fn read_resource(user: *mut c_void, uri: *const c_char, kind: c_int) -> *mut c_char {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let state = unsafe { &mut *(user as *mut CallbackState<'_, '_>) };
        if (kind == 1 && !state.resolve) || (kind == 2 && !state.allow_document) {
            state.error = Some(
                if kind == 1 {
                    "XSLT includes require resolveExternals"
                } else {
                    "XSLT document() requires AllowDocumentFunction"
                }
                .into(),
            );
            return std::ptr::null_mut();
        }
        let name = unsafe { CStr::from_ptr(uri) }
            .to_str()
            .map_err(dom::error)
            .and_then(local_name);
        match name
            .and_then(|s| state.runtime.xml_file_text(&s))
            .and_then(|s| c(&s))
        {
            Ok(s) => s.into_raw(),
            Err(e) => {
                state.error = Some(e.to_string());
                std::ptr::null_mut()
            }
        }
    }));
    result.unwrap_or(std::ptr::null_mut())
}
extern "C" fn free_text(s: *mut c_char) {
    if !s.is_null() {
        unsafe {
            drop(CString::from_raw(s));
        }
    }
}
impl Run {
    fn new(state: &mut CallbackState<'_, '_>) -> Self {
        Self {
            user: state as *mut _ as *mut c_void,
            cancelled,
            load: read_resource,
            free_text,
            allow_scripts: 0,
            error: [0; 8192],
        }
    }
    fn failure(&self, state: &CallbackState<'_, '_>) -> Fault {
        let text = state.error.clone().unwrap_or_else(|| {
            unsafe { CStr::from_ptr(self.error.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        });
        dom::error(if text.trim().is_empty() {
            "XSLT transformation failed"
        } else {
            text.trim()
        })
    }
}
impl Compiled {
    fn new(
        rt: &mut Runtime,
        s: &Snapshot,
        frozen: Option<dom::FrozenTree>,
    ) -> Result<Arc<Self>, Fault> {
        crate::execution::check()?;
        static INIT: Once = Once::new();
        INIT.call_once(|| unsafe { cx_initialize() });
        let input = c(&s.xml)?;
        let base = c(&s.base)?;
        let mut state = CallbackState {
            runtime: rt,
            error: None,
            resolve: s.resolve,
            allow_document: s.allow_document,
        };
        let mut run = Run::new(&mut state);
        run.allow_scripts = s.allow_scripts as c_int;
        let style = unsafe { cx_compile(input.as_ptr(), base.as_ptr(), &mut run) };
        if style.is_null() {
            crate::execution::check()?;
            return Err(run.failure(&state));
        }
        let result = Arc::new(Self {
            style: Mutex::new(OwnedStyle(style)),
            allow_document: s.allow_document,
            _frozen: frozen,
        });
        crate::execution::check()?;
        Ok(result)
    }
    fn transform(
        &self,
        rt: &mut Runtime,
        source: &Handle,
        params: &[Parameter],
        mode: &str,
        mode_uri: &str,
    ) -> Result<Transformed, Fault> {
        let (s, graph) = {
            let _guard = dom::snapshot_guard();
            let s = snapshot_locked(source)?;
            let graph = param_nodes::Graph::new(&s, params)?;
            (s, graph)
        };
        let input = c(&s.xml)?;
        let base = c(&s.base)?;
        let path = c(&s.node_path)?;
        let mode = c(mode)?;
        let mode_uri = c(mode_uri)?;
        let strings = params
            .iter()
            .map(|p| Ok((c(&p.name)?, c(&p.uri)?, c(&p.value)?)))
            .collect::<Result<Vec<_>, Fault>>()?;
        let documents = graph.documents();
        let nodes = graph.nodes();
        let args = strings
            .iter()
            .zip(params)
            .zip(&nodes)
            .map(|(((n, u, v), p), nodes)| NativeParam {
                name: n.as_ptr(),
                uri: u.as_ptr(),
                value: v.as_ptr(),
                string_value: if p.nodes.is_some() {
                    2
                } else {
                    p.string_value as c_int
                },
                nodes: nodes.as_ptr(),
                node_count: nodes.len() as c_int,
            })
            .collect::<Vec<_>>();
        // Wait cancellably if another processor uses this compiled template.
        let style = loop {
            crate::execution::check()?;
            match self.style.try_lock() {
                Ok(g) => break g,
                Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        };
        let mut state = CallbackState {
            runtime: rt,
            error: None,
            resolve: true,
            allow_document: self.allow_document,
        };
        let mut run = Run::new(&mut state);
        let mut bytes = std::ptr::null_mut();
        let mut length = 0;
        let mut method = 0;
        let ok = unsafe {
            cx_transform(
                style.0,
                input.as_ptr(),
                base.as_ptr(),
                path.as_ptr(),
                args.as_ptr(),
                args.len() as c_int,
                documents.as_ptr(),
                documents.len() as c_int,
                mode.as_ptr(),
                mode_uri.as_ptr(),
                &mut run,
                &mut bytes,
                &mut length,
                &mut method,
            )
        };
        let data = if !bytes.is_null() && length >= 0 {
            unsafe { std::slice::from_raw_parts(bytes, length as usize) }.to_vec()
        } else {
            Vec::new()
        };
        unsafe { cx_free_result(bytes as *mut c_void) };
        crate::execution::check()?;
        if ok == 0 || state.error.is_some() {
            return Err(run.failure(&state));
        }
        let output = String::from_utf8(data).map_err(dom::error)?;
        Ok(Transformed {
            text: serialized(output, method),
            method,
        })
    }
}
fn serialized(mut s: String, method: i32) -> String {
    if method == 2 {
        return s;
    }
    // The HTML document serializer adds a trailing LF. XML with indent=0
    // does not: a final LF there belongs to the actual transformation result.
    if method == 1 && s.ends_with('\n') {
        s.pop();
    }
    if s.starts_with("<?xml ") {
        if let Some(end) = s.find("?>") {
            let declaration = s[..end + 2].replace(" encoding=\"UTF-8\"", "");
            let tail = s[end + 2..]
                .strip_prefix('\n')
                .unwrap_or(&s[end + 2..])
                .to_owned();
            s = declaration + &tail;
        }
    }
    if method == 0 {
        s = empty_elements(&s);
    }
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}
fn empty_elements(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    while let Some(off) = s[at..].find('<') {
        let start = at + off;
        out.push_str(&s[at..start]);
        let special = if s[start..].starts_with("<![CDATA[") {
            Some("]]>")
        } else if s[start..].starts_with("<!--") {
            Some("-->")
        } else if s[start..].starts_with("<?") {
            Some("?>")
        } else {
            None
        };
        if let Some(end) = special {
            if let Some(n) = s[start..].find(end) {
                at = start + n + end.len();
                out.push_str(&s[start..at]);
                continue;
            }
        }
        let mut i = start + 1;
        let mut quote = 0;
        while i < b.len() {
            let ch = b[i];
            if quote != 0 {
                if ch == quote {
                    quote = 0
                }
            } else if ch == b'\'' || ch == b'"' {
                quote = ch
            } else if ch == b'>' {
                break;
            }
            i += 1;
        }
        if i == b.len() {
            out.push_str(&s[start..]);
            return out;
        }
        let tag = &s[start..=i];
        if b.get(start + 1).is_some_and(|c| *c != b'/' && *c != b'!') {
            out.push_str(&ordered_tag(tag));
        } else {
            out.push_str(tag);
        }
        at = i + 1;
    }
    out.push_str(&s[at..]);
    out
}
fn ordered_tag(tag: &str) -> String {
    let b = tag.as_bytes();
    let mut i = 1;
    while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'/' | b'>') {
        i += 1;
    }
    let name = &tag[..i];
    let mut attrs = Vec::new();
    let mut ns = Vec::new();
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i == b.len() || matches!(b[i], b'/' | b'>') {
            break;
        }
        let start = i;
        while i < b.len() && b[i] != b'=' {
            i += 1;
        }
        if i == b.len() {
            return tag.into();
        }
        let key = tag[start..i].trim();
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i == b.len() || !matches!(b[i], b'\'' | b'"') {
            return tag.into();
        }
        let q = b[i];
        i += 1;
        while i < b.len() && b[i] != q {
            i += 1;
        }
        if i == b.len() {
            return tag.into();
        }
        i += 1;
        if key == "xmlns" || key.starts_with("xmlns:") {
            ns.push(&tag[start..i]);
        } else {
            attrs.push(&tag[start..i]);
        }
    }
    let mut out = name.to_owned();
    for attr in attrs.into_iter().chain(ns) {
        out.push(' ');
        out.push_str(attr);
    }
    out.push_str(if tag.ends_with("/>") { " />" } else { ">" });
    out
}
pub(super) fn is_method(name: &str) -> bool {
    matches!(
        name,
        "transformNode"
            | "transformNodeToObject"
            | "createProcessor"
            | "transform"
            | "addParameter"
            | "setStartMode"
            | "reset"
    )
}
pub(super) fn member(object: &Handle, key: &str) -> Option<Result<Value, Fault>> {
    let mut o = object.borrow_mut();
    let value = match &mut *o {
        XmlObject::Template(t) => match key {
            "stylesheet" => Ok(t.source.clone().map(Value::Xml).unwrap_or(Value::Null)),
            "createProcessor" => Ok(Value::XmlMethod(object.clone(), key.into())),
            _ => Err(dom::error(format!(
                "XSLTemplate member {key} is unavailable"
            ))),
        },
        XmlObject::Processor(p) => match key {
            "input" => Ok(p
                .input_name
                .clone()
                .map(|s| Value::String(s.into()))
                .unwrap_or_else(|| p.input.clone().map(Value::Xml).unwrap_or(Value::Null))),
            "output" => Ok(p
                .target
                .clone()
                .map(Value::Xml)
                .unwrap_or_else(|| Value::String(ks_text(std::mem::take(&mut p.output)).into()))),
            "ownerTemplate" => Ok(Value::Xml(p.owner.clone())),
            "readyState" => Ok(Value::numeric(if p.ready {
                4.0
            } else if p.input.is_some() {
                2.0
            } else {
                0.0
            })),
            "startMode" => Ok(Value::String(p.mode.clone().into())),
            "startModeURI" => Ok(Value::String(p.mode_uri.clone().into())),
            "transform" | "addParameter" | "setStartMode" | "reset" => {
                Ok(Value::XmlMethod(object.clone(), key.into()))
            }
            _ => Err(dom::error(format!(
                "XSLProcessor member {key} is unavailable"
            ))),
        },
        _ if matches!(key, "transformNode" | "transformNodeToObject") => {
            Ok(Value::XmlMethod(object.clone(), key.into()))
        }
        _ => return None,
    };
    Some(value)
}
fn output_document(target: &Handle, result: &Transformed) -> Result<(), Fault> {
    let _guard = dom::read_guard();
    dom::check_writable(target)?;
    let mut out = target.borrow_mut();
    let XmlObject::Document(d) = &mut *out else {
        return Err(dom::error("XSLT output must be a DOM document"));
    };
    // MSXML clears the destination on parse failure; old node references remain
    // detached and readable. Text output is parsed too, but does not throw.
    if !load(d, result.text.clone()) {
        d.parse_error.code = if result.method == 2 {
            0xc00ce556
        } else if d
            .parse_error
            .reason
            .contains("content after the root element")
        {
            0xc00ce555
        } else {
            0xc00ce56d
        };
        if result.method != 2 {
            return Err(dom::error(&d.parse_error.reason));
        }
    }
    Ok(())
}
pub(super) fn call(
    rt: &mut Runtime,
    object: Handle,
    method: &str,
    values: &[Value],
) -> Result<Value, Fault> {
    match (method, values) {
        ("transformNode", [Value::Xml(style)])
        | ("transformNodeToObject", [Value::Xml(style), _]) => {
            let stylesheet = snapshot(style)?;
            let compiled = Compiled::new(rt, &stylesheet, None)?;
            let text = compiled.transform(rt, &object, &[], "", "")?;
            if method == "transformNode" {
                Ok(Value::String(ks_text(text.text).into()))
            } else {
                let Value::Xml(out) = &values[1] else {
                    return Err(dom::error("XSLT output must be a DOM document"));
                };
                output_document(out, &text)?;
                Ok(Value::Null)
            }
        }
        ("createProcessor", []) => {
            let (compiled, legacy_null) = match &*object.borrow() {
                XmlObject::Template(t) => (
                    t.compiled
                        .clone()
                        .ok_or_else(|| dom::error("XSLTemplate has no stylesheet"))?,
                    t.legacy_null,
                ),
                _ => return Err(dom::error("XSLTemplate expected")),
            };
            Ok(wrap(XmlObject::Processor(Processor {
                owner: object,
                compiled,
                input: None,
                input_name: None,
                target: None,
                output: String::new(),
                params: Vec::new(),
                mode: String::new(),
                mode_uri: String::new(),
                ready: false,
                legacy_null,
            })))
        }
        ("transform", []) => {
            let (compiled, input, target, params, mode, uri) = {
                let o = object.borrow();
                let XmlObject::Processor(p) = &*o else {
                    return Err(dom::error("XSLProcessor expected"));
                };
                (
                    p.compiled.clone(),
                    p.input
                        .clone()
                        .ok_or_else(|| dom::error("XSLProcessor has no input"))?,
                    p.target.clone(),
                    p.params.clone(),
                    p.mode.clone(),
                    p.mode_uri.clone(),
                )
            };
            let text = compiled.transform(rt, &input, &params, &mode, &uri)?;
            if let Some(t) = target {
                output_document(&t, &text)?;
            }
            if let XmlObject::Processor(p) = &mut *object.borrow_mut() {
                p.output = text.text;
                p.ready = true;
            }
            Ok(Value::Bool(true))
        }
        ("addParameter", [name, value]) | ("addParameter", [name, value, _]) => {
            let name = name.text();
            if !valid_name(&name) {
                return Err(dom::error("XSLT parameter requires a local name"));
            }
            let uri = values.get(2).map(Value::text).unwrap_or_default();
            let nodes = if let Value::Xml(h) = value {
                Some(dom::xslt_parameter_nodes(h)?)
            } else {
                None
            };
            let (text, string_value) = match value {
                Value::String(_) => (value.text(), true),
                Value::Bool(b) => (if *b { "true()" } else { "false()" }.into(), false),
                Value::Number(_) => (value.text(), false),
                Value::Xml(_) | Value::Null => (String::new(), true),
                _ => {
                    return Err(dom::error(
                        "XSLT parameter must be a string, number, boolean or XML selection",
                    ))
                }
            };
            let mut o = object.borrow_mut();
            let XmlObject::Processor(p) = &mut *o else {
                return Err(dom::error("XSLProcessor expected"));
            };
            if matches!(value, Value::Null) && p.legacy_null {
                return Err(dom::error(
                    "MSXML 3 does not support removing XSLT parameters with Null",
                ));
            }
            p.params.retain(|x| x.name != name || x.uri != uri);
            if !matches!(value, Value::Null) {
                p.params.push(Parameter {
                    name,
                    uri,
                    value: text,
                    string_value,
                    nodes,
                });
            }
            p.ready = false;
            p.output.clear();
            Ok(Value::Null)
        }
        ("setStartMode", [name]) | ("setStartMode", [name, _]) => {
            let mut o = object.borrow_mut();
            let XmlObject::Processor(p) = &mut *o else {
                return Err(dom::error("XSLProcessor expected"));
            };
            p.mode = name.text();
            p.mode_uri = values.get(1).map(Value::text).unwrap_or_default();
            p.ready = false;
            p.output.clear();
            Ok(Value::Null)
        }
        ("reset", []) => {
            let mut o = object.borrow_mut();
            let XmlObject::Processor(p) = &mut *o else {
                return Err(dom::error("XSLProcessor expected"));
            };
            p.output.clear();
            p.ready = false;
            Ok(Value::Null)
        }
        _ => Err(dom::error(format!("Invalid arguments to XSLT {method}"))),
    }
}
impl Runtime<'_> {
    pub(in crate::ks::runtime) fn xml_set_property(
        &mut self,
        object: &Handle,
        key: &str,
        value: Value,
    ) -> Result<(), Fault> {
        let key = if sax::is_object(object) { key } else { properties::dispatch_name(key) };
        if key == "stylesheet" && matches!(&*object.borrow(), XmlObject::Template(_)) {
            let Value::Xml(doc) = value else {
                return Err(dom::error("XML stylesheet expected"));
            };
            let frozen = dom::freeze(&doc)?;
            let s = snapshot(&doc)?;
            let compiled = Compiled::new(self, &s, Some(frozen))?;
            if let XmlObject::Template(t) = &mut *object.borrow_mut() {
                t.source = Some(doc);
                t.compiled = Some(compiled);
            }
            return Ok(());
        }
        if matches!(&*object.borrow(), XmlObject::Processor(_)) {
            let mut input_name = None;
            let new = match value {
                Value::String(ref s) if key == "input" => {
                    let path = local_name(&s.borrow())?;
                    let source = self
                        .xml_file_text(&path)
                        .map_err(|e| dom::error(e.to_string()))?;
                    let mut doc = XmlDocument {
                        validate_on_parse: false,
                        asynchronous: false,
                        ..XmlDocument::default()
                    };
                    if !load(&mut doc, source) {
                        return Err(dom::error(doc.parse_error.reason));
                    }
                    doc.source_path = Some(file_base(self, &path));
                    input_name = Some(s.to_string());
                    Some(Arc::new(crate::ks::shared_cell::Cell::new(
                        XmlObject::Document(doc),
                    )))
                }
                Value::Xml(ref h) => {
                    if key == "input" {
                        snapshot(h)?;
                    } else if key == "output" && !matches!(&*h.borrow(), XmlObject::Document(_)) {
                        return Err(dom::error("XSLT output must be a DOM document"));
                    }
                    Some(h.clone())
                }
                Value::Null => None,
                _ => return Err(dom::error("XSLT input/output requires a DOM document")),
            };
            let mut o = object.borrow_mut();
            let XmlObject::Processor(p) = &mut *o else {
                unreachable!()
            };
            match key {
                "input" => {
                    p.input = new;
                    p.input_name = input_name;
                    p.ready = false;
                    p.output.clear();
                }
                "output" => {
                    p.target = new;
                    p.output.clear();
                    p.ready = false;
                }
                _ => {
                    return Err(dom::error(format!(
                        "XSLProcessor property {key} is read-only"
                    )))
                }
            }
            return Ok(());
        }
        set_property(object, key, value)
    }
}
