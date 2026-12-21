//! Portable subset of MSXML used by the stored XML/BRAS libraries.
//! These are data objects, not general COM activation or external resolvers.
use super::*;
use std::collections::BTreeMap;
#[path = "xml_dom.rs"]
mod dom;
#[path = "xml_xslt.rs"]
mod xslt;
#[path = "xml_sax_ole.rs"]
mod sax;
#[path = "xml_properties.rs"]
mod properties;
#[path = "automation_dictionary.rs"]
mod dictionary;
#[path = "xml_schema.rs"]
mod schema;
#[path = "xml_schema_cache.rs"]
mod schema_cache;
use schema_cache::{CompiledSchema, SchemaCache};
#[path = "xml_xdr.rs"]
mod xdr;

pub(super) type Handle = Arc<crate::ks::shared_cell::Cell<XmlObject>>;
const NOT_WELL_FORMED: u32 = 0xc00ce223;
const NO_SCHEMA: u32 = 0xc00ce224;
const INVALID_CONTENT: u32 = 0xc00ce014;

fn file_encoding(source: &str) -> Result<&'static encoding_rs::Encoding, String> {
    let prefix = source.trim_start_matches('\u{feff}');
    if !prefix.starts_with("<?xml ") {
        return Ok(encoding_rs::UTF_8);
    }
    let end = prefix.find("?>").ok_or("Invalid XML declaration")?;
    let attrs = parse(&format!("<n {}/>", &prefix[6..end]))?;
    let name = attrs
        .attribute(attrs.root_element().unwrap(), "encoding")
        .unwrap_or("utf-8");
    encoding_rs::Encoding::for_label(name.as_bytes())
        .ok_or_else(|| format!("Unknown XML encoding {name}"))
}
pub(super) fn decode_file(bytes: &[u8]) -> Result<String, String> {
    let (encoding, skip) = if bytes.starts_with(&[0xff, 0xfe]) {
        (encoding_rs::UTF_16LE, 2)
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        (encoding_rs::UTF_16BE, 2)
    } else if bytes.starts_with(&[b'<', 0, b'?', 0]) {
        (encoding_rs::UTF_16LE, 0)
    } else if bytes.starts_with(&[0, b'<', 0, b'?']) {
        (encoding_rs::UTF_16BE, 0)
    } else {
        // The declaration is ASCII even when the body is Windows-1251.
        let end = bytes
            .windows(2)
            .position(|s| s == b"?>")
            .map(|i| i + 2)
            .unwrap_or(0);
        (
            file_encoding(std::str::from_utf8(&bytes[..end]).map_err(|e| e.to_string())?)?,
            0,
        )
    };
    let (s, _, bad) = encoding.decode(&bytes[skip..]);
    if bad {
        return Err("Invalid encoded XML file".into());
    }
    Ok(s.into_owned())
}
fn encode_file(source: &str) -> Result<Vec<u8>, String> {
    let encoding = file_encoding(source)?;
    if encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE {
        let little = encoding == encoding_rs::UTF_16LE;
        let mut out = if little {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        for c in source.encode_utf16() {
            out.extend_from_slice(&if little {
                c.to_le_bytes()
            } else {
                c.to_be_bytes()
            });
        }
        return Ok(out);
    }
    let (out, _, bad) = encoding.encode(source);
    if bad {
        return Err("XML contains characters outside its declared encoding".into());
    }
    Ok(out.into_owned())
}

#[derive(Clone, Debug, Default)]
struct ParseError {
    code: u32,
    reason: String,
}

impl ParseError {
    fn new(code: u32, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }
    fn value(&self) -> Value {
        Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
            ("errorCode".into(), Value::numeric(self.code as i32 as f64)),
            ("reason".into(), Value::String(self.reason.clone().into())),
        ]))))
    }
}

pub(super) enum XmlObject {
    Dictionary(dictionary::Dictionary),
    Sax(sax::Object),
    Template(xslt::Template),
    Processor(xslt::Processor),
    Implementation,
    Document(XmlDocument),
    DocumentView(Handle),
    Schemas(SchemaCache),
    SchemaInfo(Arc<schema_cache::Entry>),
    SchemaElements(Arc<schema_cache::Entry>),
    Node(dom::NodeHandle),
    Nodes(dom::Nodes),
}
impl std::fmt::Debug for XmlObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Dictionary(_) => f.write_str("Scripting.Dictionary"),
            Self::Sax(_) => f.write_str("XMLSAX"),
            Self::Template(_) => f.write_str("XSLTemplate"),
            Self::Processor(_) => f.write_str("XSLProcessor"),
            Self::Implementation => f.write_str("XMLDOMImplementation"),
            Self::Document(d) => write!(f, "XMLDocument({} nodes)", d.tree.borrow().doc.len()),
            Self::DocumentView(_) => write!(f, "XMLDocumentView"),
            Self::Schemas(s) => write!(f, "XMLSchemaCache({} schemas)", s.entries.len()),
            Self::SchemaInfo(_) => f.write_str("ISchema"),
            Self::SchemaElements(_) => f.write_str("ISchemaItemCollection"),
            Self::Node(_) => write!(f, "XMLNode"),
            Self::Nodes(_) => write!(f, "XMLNodeList"),
        }
    }
}
pub(super) fn string_value(object: &Handle) -> String {
    dom::interface_name(&object.borrow()).unwrap_or("[object OLEobject]").into()
}
pub(super) struct XmlDocument {
    legacy_datatypes: bool,
    source_path: Option<String>,
    resolve_externals: bool,
    allow_document_function: bool,
    allow_xslt_script: bool,
    prohibit_dtd: bool,
    tree: dom::TreeHandle,
    preserve: bool,
    namespaces: String,
    namespace_bindings: Vec<(String, String)>,
    schemas: Option<Handle>,
    validate_on_parse: bool,
    asynchronous: bool,
    parse_error: ParseError,
}
impl Default for XmlDocument {
    fn default() -> Self {
        Self {
            legacy_datatypes: false,
            source_path: None,
            resolve_externals: false,
            allow_document_function: false,
            allow_xslt_script: false,
            prohibit_dtd: true,
            tree: dom::tree_handle(dom::Tree::new(oxml::Document::empty(), "", false)),
            preserve: false,
            namespaces: String::new(),
            namespace_bindings: Vec::new(),
            schemas: None,
            validate_on_parse: true,
            asynchronous: true,
            parse_error: ParseError::default(),
        }
    }
}

fn parse(source: &str) -> Result<oxml::Document, String> {
    // MSXML 6's ProhibitDTD remains enabled. Skip only actual prolog comments
    // and processing instructions, not occurrences inside text/CDATA.
    let mut prolog = source.trim_start_matches('\u{feff}').trim_start();
    loop {
        let (start, end) = if prolog.starts_with("<!--") {
            (4, "-->")
        } else if prolog.starts_with("<?") {
            (2, "?>")
        } else {
            break;
        };
        let Some(at) = prolog[start..].find(end) else {
            break;
        };
        prolog = prolog[start + at + end.len()..].trim_start();
    }
    if prolog.starts_with("<!DOCTYPE") {
        return Err("XML DTD is prohibited; external entities are not resolved".into());
    }
    let mut limits = oxml::Limits::default();
    limits.max_input_bytes = Some(128 * 1024 * 1024);
    limits.max_nodes = Some(1_000_000);
    oxml::parse_with(source, limits).map_err(|e| e.to_string())
}

fn validate(doc: &XmlDocument, loading: bool) -> ParseError {
    // The validation response identifies elements by ordinal. Keep the
    // same tree locked through application, but release the cache on lookup.
    let mut tree = doc.tree.borrow_mut();
    if tree.has_dtd() {
        return match dom::parse_dtd(None, &tree.file_xml(), doc.source_path.as_deref().unwrap_or(""), doc.preserve, true, doc.resolve_externals, tree.dtd_resources.clone()) {
            Ok(_) => ParseError::default(), Err(e) => e,
        };
    }
    let Some(root) = tree.doc.root_element() else {
        return ParseError::new(NOT_WELL_FORMED, "XML document has no valid root element");
    };
    let Some(cache) = &doc.schemas else {
        return ParseError::new(NO_SCHEMA, "No XML schema is associated with this document");
    };
    let namespace = tree.doc.element_name(root).and_then(|n| n.namespace.as_deref()).unwrap_or("");
    let Some(entry) = schema_cache::lookup(cache, namespace) else {
        return ParseError::new(NO_SCHEMA, format!("No XML schema for namespace {namespace:?}"));
    };
    let result = match entry.compiled() {
        Ok(CompiledSchema::Xsd(schema)) => schema.validate(&tree.file_xml())
            .and_then(|defaults| dom::schema_defaults(&mut tree, &defaults).map_err(|e| e.to_string())),
        Ok(CompiledSchema::Xdr(schema)) =>
            schema.apply(&mut tree, true, loading).map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    match result {
        Ok(()) => ParseError::default(),
        Err(e) => ParseError::new(INVALID_CONTENT, e),
    }
}
fn load(doc: &mut XmlDocument, source: String) -> bool {
    let prepared = if !doc.prohibit_dtd && dom::contains_dtd(&source) {
        Some(dom::parse_dtd(None, &source, "", doc.preserve, doc.validate_on_parse, doc.resolve_externals, BTreeMap::new()))
    } else { None };
    load_prepared(doc, source, prepared)
}
fn load_prepared(doc: &mut XmlDocument, source: String, prepared: Option<Result<dom::Tree, ParseError>>) -> bool {
    doc.source_path = None;
    // Old element handles remain usable after loadXML, but cease to be children
    // of the document. Do not invalidate their arena IDs.
    {
        let mut old = doc.tree.borrow_mut();
        let root = old.doc.root();
        for child in old.doc.children(root).to_vec() {
            let _ = old.doc.detach(child);
        }
    }
    doc.tree = dom::tree_handle(dom::Tree::new(oxml::Document::empty(), "", doc.preserve));
    doc.tree.borrow_mut().legacy_datatypes = doc.legacy_datatypes;
    doc.parse_error = ParseError::default();
    match prepared.unwrap_or_else(||dom::Tree::parse(&source, doc.preserve).map_err(|e|ParseError::new(NOT_WELL_FORMED,e))) {
        Ok(mut tree) => {
            tree.legacy_datatypes = doc.legacy_datatypes;
            doc.tree = dom::tree_handle(tree);
        }
        Err(e) => {
            doc.parse_error = e;
            return false;
        }
    }
    if !doc.validate_on_parse {
        if let Some(cache) = &doc.schemas {
            let mut tree = doc.tree.borrow_mut();
            let ns = tree.doc.root_element().and_then(|id| tree.doc.element_name(id))
                .and_then(|name| name.namespace.as_deref()).unwrap_or("");
            if let Some(entry) = schema_cache::lookup(cache, ns).filter(|e| e.legacy) {
                if let Ok(CompiledSchema::Xdr(schema)) = entry.compiled() {
                    if let Err(e) = schema.apply(&mut tree, false, true) {
                        doc.parse_error = ParseError::new(INVALID_CONTENT, e.to_string());
                    }
                }
            }
        }
    }
    if doc.validate_on_parse && doc.schemas.is_some() {
        doc.parse_error = validate(doc,true);
        if doc.parse_error.code != 0 {
            doc.tree=dom::tree_handle(dom::Tree::new(oxml::Document::empty(),"",doc.preserve));
            doc.tree.borrow_mut().legacy_datatypes=doc.legacy_datatypes;
        }
    }
    doc.parse_error.code == 0
}

pub(super) fn from_source(source: String, validate_on_parse: bool) -> Result<Value, Fault> {
    let mut doc = XmlDocument {
        validate_on_parse,
        asynchronous: false,
        ..Default::default()
    };
    if !source.is_empty() && !load(&mut doc, source) {
        return Err(doc.parse_error.reason.into());
    }
    Ok(Value::Xml(Arc::new(crate::ks::shared_cell::Cell::new(
        XmlObject::Document(doc),
    ))))
}

pub(super) fn construct(values: &[Value]) -> Result<Value, Fault> {
    let [Value::String(progid)] = values else {
        return Err("OLEobject expects a ProgID string".into());
    };
    let id = progid.to_ascii_lowercase();
    if id == "cadescom.hasheddata" {
        return Ok(hashed_data::construct());
    }
    if let Some(object) = sax::construct(&id) {
        return Ok(Value::Xml(Arc::new(crate::ks::shared_cell::Cell::new(XmlObject::Sax(object)))));
    }
    let object = match id.as_str() {
        "scripting.dictionary" => XmlObject::Dictionary(dictionary::Dictionary::default()),
        "msxml2.domdocument.6.0"
        | "msxml2.freethreadeddomdocument.6.0"
        | "msxml2.domdocument.4.0"
        | "msxml2.freethreadeddomdocument.4.0"
        | "msxml2.domdocument.3.0"
        | "msxml2.freethreadeddomdocument.3.0"
        | "msxml2.domdocument"
        | "msxml2.freethreadeddomdocument"
        | "microsoft.xmldom" => XmlObject::Document(XmlDocument {
            legacy_datatypes: !id.ends_with(".6.0"),
            resolve_externals: !id.ends_with(".6.0"),
            allow_xslt_script: !id.ends_with(".6.0"),
            prohibit_dtd: id.ends_with(".6.0"),
            ..Default::default()
        }),
        "msxml2.xmlschemacache.6.0" | "msxml2.xmlschemacache.3.0" | "msxml2.xmlschemacache" | "msxml2.xmlschemacache.4.0" => XmlObject::Schemas(SchemaCache::new(!id.ends_with(".6.0"))),
        "msxml2.xsltemplate.6.0"
        | "msxml2.xsltemplate.4.0"
        | "msxml2.xsltemplate.3.0"
        | "msxml2.xsltemplate" => XmlObject::Template(xslt::Template::new(
            id.ends_with(".3.0") || id == "msxml2.xsltemplate",
        )),
        _ => {
            // Native automation construction failures are catchable (7075).
            // Application forms use this to show missing-component UI. Do not pretend
            // that the component exists or silently activate arbitrary COM.
            return Err(Fault::api(7075, format!(
                "OLEobject {progid:?} is not implemented in Codex-AIs; arbitrary COM activation is unavailable"
            )));
        }
    };
    if let XmlObject::Document(doc) = &object {
        doc.tree.borrow_mut().legacy_datatypes = doc.legacy_datatypes;
    }
    Ok(Value::Xml(Arc::new(crate::ks::shared_cell::Cell::new(object))))
}

pub(super) fn member(object: &Handle, key: &str) -> Result<Value, Fault> {
    if dictionary::is_object(object) { return dictionary::member(object,key); }
    if sax::is_object(object) {
        return sax::member(object, key);
    }
    let key = properties::dispatch_name(key);
    let _guard = dom::read_guard();
    member_inner(object, key)
}
fn member_inner(object: &Handle, key: &str) -> Result<Value, Fault> {
    if let Some(value) = xslt::member(object, key) {
        return value;
    }
    if let Some(target) = document_view(object) {
        return member_inner(&target, key);
    }
    if let Some(n) = dom::context(object) {
        if !matches!(
            key,
            "parseError"
                | "schemas"
                | "validateOnParse"
                | "async"
                | "resolveExternals"
                | "readyState"
                | "preserveWhiteSpace"
        ) {
            return dom::member(&n, key);
        }
    }
    match &*object.borrow() {
        XmlObject::Template(_) | XmlObject::Processor(_) | XmlObject::Sax(_) | XmlObject::Dictionary(_) => unreachable!(),
        XmlObject::Implementation => Err(dom::error(format!(
            "Implementation member {key} is unavailable"
        ))),
        XmlObject::Node(_) => Err(dom::error(format!("node member {key} is unavailable"))),
        XmlObject::DocumentView(_) => unreachable!(),
        XmlObject::Nodes(list) => dom::list_member(list, key),
        XmlObject::Document(doc) => match key {
            "parseError" => Ok(doc.parse_error.value()),
            "schemas" => Ok(doc
                .schemas
                .as_ref()
                .map(|s| Value::Xml(s.clone()))
                .unwrap_or(Value::Null)),
            "validateOnParse" => Ok(Value::Bool(doc.validate_on_parse)),
            "async" => Ok(Value::Bool(doc.asynchronous)),
            "preserveWhiteSpace" => Ok(Value::Bool(doc.preserve)),
            "resolveExternals" => Ok(Value::Bool(doc.resolve_externals)),
            "readyState" => Ok(Value::numeric(4.0)),
            "loadXML" | "validate" | "setProperty" | "getProperty" => {
                Ok(Value::XmlMethod(object.clone(), key.into()))
            }
            _ => Err(dom::error(format!(
                "MSXML document member {key} is not implemented"
            ))),
        },
        XmlObject::SchemaInfo(entry) => entry.member(key),
        XmlObject::SchemaElements(entry) => entry.elements_member(key),
        XmlObject::Schemas(cache) => match key {
            "length" => Ok(Value::numeric(cache.entries.len() as f64)),
            "validateOnLoad" if cache.legacy => Ok(Value::Null),
            "validateOnLoad" => Ok(Value::Bool(cache.validate_on_load)),
            "add" | "get" | "remove" | "namespaceURI" | "getSchema" => {
                Ok(Value::XmlMethod(object.clone(), key.into()))
            }
            _ => Err(dom::error(format!(
                "MSXML schema cache member {key} is not implemented"
            ))),
        },
    }
}
fn document_view(object: &Handle) -> Option<Handle> {
    match &*object.borrow() {
        XmlObject::DocumentView(target) => Some(target.clone()),
        XmlObject::Node(handle) => {
            let n = handle.borrow().clone();
            if n.id == n.tree.borrow().doc.root() {
                Some(n.owner.clone())
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn member_for_call(object: &Handle, key: &str) -> Result<Value, Fault> {
    if dictionary::is_object(object) {return dictionary::member(object,key);}
    if sax::is_object(object) {
        return Ok(Value::XmlMethod(object.clone(), key.into()));
    }
    let key = properties::dispatch_name(key);
    if key == "getSchema" && matches!(&*object.borrow(), XmlObject::Schemas(c) if !c.legacy) {
        return Ok(Value::XmlMethod(object.clone(), key.into()));
    }
    if matches!(key, "getProperty" | "setProperty")
        && !matches!(&*object.borrow(), XmlObject::Document(_))
        && document_view(object).is_none()
    {
        return Err(Fault::api(7010, "Unknown Automation method"));
    }
    if dom::is_method(key)
        || xslt::is_method(key)
        || matches!(
            key,
            "transformNode"
                | "transformNodeToObject"
                | "createProcessor"
                | "transform"
                | "addParameter"
                | "setStartMode"
                | "reset"
                | "loadXML"
                | "hasFeature"
                | "load"
                | "save"
                | "validate"
                | "setProperty"
                | "getProperty"
                | "add"
                | "get"
                | "remove"
                | "namespaceURI"
                // KS exposes this inherited call, but MSXML has no usable
                // conversion implementation: Invoke fails with 7075. A truly
                // unknown method fails during name lookup with 7010 instead.
                | "toString"
        )
    {
        return Ok(Value::XmlMethod(object.clone(), key.into()));
    }
    Err(Fault::api(7010, format!("Unknown Automation method {key}")))
}

pub(super) fn set_property(object: &Handle, key: &str, value: Value) -> Result<(), Fault> {
    if dictionary::is_object(object) { return dictionary::set(object,key,value); }
    if sax::is_object(object) {
        return sax::set(object, key, value);
    }
    let key = properties::dispatch_name(key);
    let _guard = dom::property_guard(object, key);
    if matches!(
        key,
        "documentElement" | "text" | "nodeValue" | "value" | "data" | "nodeTypedValue" | "dataType"
    ) {
        dom::check_writable(object)?;
    }
    if key == "documentElement" {
        if let Value::Xml(source) = &value {
            dom::check_writable(source)?;
        }
    }
    set_property_inner(object, key, value)
}
fn set_property_inner(object: &Handle, key: &str, value: Value) -> Result<(), Fault> {
    if let Some(target) = document_view(object) {
        return set_property_inner(&target, key, value);
    }
    if key == "documentElement" {
        return dom::set_root(object, &value);
    }
    if matches!(
        key,
        "text" | "nodeValue" | "value" | "data" | "nodeTypedValue" | "dataType"
    ) {
        if let Some(n) = dom::context(object) {
            return dom::set(&n, key, &value);
        }
    }
    if key == "validateOnLoad" {
        let enabled = properties::boolean(&value)?;
        if let XmlObject::Schemas(cache) = &mut *object.borrow_mut() {
            if cache.legacy { return Err(dom::error("validateOnLoad requires an XSD schema cache")); }
            cache.validate_on_load = enabled;
            return Ok(());
        }
    }
    let schemas = if key == "schemas" {
        match &value {
            Value::Null => None,
            Value::Xml(other)
                if !Arc::ptr_eq(object, other)
                    && matches!(&*other.borrow(), XmlObject::Schemas(_)) =>
            {
                Some(other.clone())
            }
            _ => {
                return Err(dom::error(
                    "XML document schemas requires an XMLSchemaCache",
                ))
            }
        }
    } else {
        None
    };
    let mut object = object.borrow_mut();
    let XmlObject::Document(doc) = &mut *object else {
        return Err(dom::error("XML schema cache properties are read-only"));
    };
    match key {
        "schemas" => doc.schemas = schemas,
        "validateOnParse" => doc.validate_on_parse = properties::boolean(&value)?,
        "async" => doc.asynchronous = properties::boolean(&value)?,
        "preserveWhiteSpace" => {
            doc.preserve = properties::boolean(&value)?;
            doc.tree.borrow_mut().preserve = doc.preserve;
        }
        "resolveExternals" => doc.resolve_externals = properties::boolean(&value)?,
        _ => {
            return Err(dom::error(format!(
                "MSXML document property {key} is not supported with this value"
            )))
        }
    }
    Ok(())
}

impl Runtime<'_> {
    fn xml_load_document(&mut self, object:&Handle, source:String, base:&str)->bool {
        let (prohibit,preserve,validate,resolve)=match &*object.borrow(){XmlObject::Document(d)=>(d.prohibit_dtd,d.preserve,d.validate_on_parse,d.resolve_externals),_=>return false};
        let prepared=if !prohibit && dom::contains_dtd(&source){Some(dom::parse_dtd(Some(self),&source,base,preserve,validate,resolve,BTreeMap::new()))}else{None};
        let mut object=object.borrow_mut();let XmlObject::Document(doc)=&mut*object else{return false;};
        load_prepared(doc,source,prepared)
    }
    pub(super) fn xml_file_text(&self, name: &str) -> Result<String, Fault> {
        if let Some(host) = &self.office {
            return decode_file(host.xml_input(name)?).map_err(dom::error);
        }
        fn read(file: &mut std::fs::File) -> Result<Vec<u8>, Fault> {
            use std::io::Read;
            let mut bytes = Vec::new();
            file.take(128 * 1024 * 1024 + 1)
                .read_to_end(&mut bytes)
                .map_err(dom::error)?;
            if bytes.len() > 128 * 1024 * 1024 {
                return Err(dom::error("XML input exceeds parser size limit"));
            }
            Ok(bytes)
        }
        let bytes = match self.open_file(name, false).map_err(dom::error)? {
            Value::File(file) => read(&mut std::fs::File::open(&file.path).map_err(dom::error)?)?,
            Value::LogFile(file) => {
                let _log = file.lock_log().map_err(dom::error)?;
                let mut handle = file.file.borrow_mut();
                read(
                    handle
                        .as_mut()
                        .ok_or_else(|| dom::error("XML input file is closed"))?,
                )?
            }
            _ => return Err(dom::error("XML.load expects a readable local file")),
        };
        decode_file(&bytes).map_err(dom::error)
    }
    pub(super) fn xml_ole_call(
        &mut self,
        object: Handle,
        method: &str,
        values: &[Value],
    ) -> Result<Value, Fault> {
        crate::execution::check()?;
        if dictionary::is_object(&object) { return dictionary::call(object,method,values); }
        if sax::is_object(&object) {
            return sax::call(self, object, method, values);
        }
        let method = properties::dispatch_name(method);
        if xslt::is_method(method)
            && (method != "reset" || matches!(&*object.borrow(), XmlObject::Processor(_)))
        {
            return xslt::call(self, object, method, values);
        }
        let _guard = dom::operation_guard(&object, method, values);
        if dom::is_mutation(method) {
            dom::check_writable(&object)?;
        }
        if matches!(
            method,
            "appendChild" | "insertBefore" | "replaceChild" | "removeChild" | "setAttributeNode" | "setNamedItem"
        ) {
            if let Some(Value::Xml(source)) = values.first() {
                dom::check_writable(source)?;
            }
        }
        let object = document_view(&object).unwrap_or(object);
        if method == "setNamedItem"
            && matches!(values.first(),Some(Value::Xml(other)) if Arc::ptr_eq(&object,other))
        {
            return Err(dom::error("Attribute node expected"));
        }
        if matches!(&*object.borrow(), XmlObject::Implementation) {
            return match (method, values) {
                ("hasFeature", [feature, version]) => Ok(Value::Bool(
                    feature.text().eq_ignore_ascii_case("XML")
                        && (version.text().is_empty() || version.text() == "1.0"),
                )),
                _ => Err(dom::error("Invalid DOM implementation method")),
            };
        }
        if dom::is_method(method) {
            let n = dom::context(&object);
            let result = if let Some(n) = n {
                dom::call(&n, method, values)
            } else {
                let mut o = object.borrow_mut();
                if let XmlObject::Nodes(list) = &mut *o {
                    dom::list_call(list, method, values)
                } else {
                    Err(dom::error("DOM method requires a node"))
                }
            };
            crate::execution::check()?;
            return result;
        }
        if matches!(&*object.borrow(), XmlObject::Schemas(_)) {
            return schema_cache::call(self, &object, method, values);
        }
        if !matches!(&*object.borrow(), XmlObject::Document(_)) {
            return Err(dom::error(format!("{method} requires an XML document")));
        }
        match (method, values) {
            ("load", [Value::String(path)]) => {
                let source = self.xml_file_text(&path.borrow());
                crate::execution::check()?;
                match source {
                    Ok(s) => {
                        let base = xslt::file_base(self, &path.borrow());
                        let loaded = self.xml_load_document(&object, s, &base);
                        if loaded {
                            if let XmlObject::Document(doc) = &mut *object.borrow_mut() { doc.source_path = Some(base); }
                        }
                        Ok(Value::Bool(loaded))
                    }
                    Err(e) => {
                        let mut o = object.borrow_mut();let XmlObject::Document(doc) = &mut *o else { unreachable!() };
                        load(doc, String::new());
                        doc.parse_error = ParseError::new(NOT_WELL_FORMED, e.to_string());
                        Ok(Value::Bool(false))
                    }
                }
            }
            ("save", [Value::String(path)]) => {
                let source = {
                    let o = object.borrow();
                    let XmlObject::Document(doc) = &*o else {
                        unreachable!()
                    };
                    let source = doc.tree.borrow().file_xml();
                    source
                };
                let bytes = encode_file(&source).map_err(dom::error)?;
                crate::execution::check()?;
                let Value::LogFile(file) = self.open_file(&path.borrow(), true).map_err(dom::error)? else {
                    return Err(dom::error("XML.save expects an authorized writable file"));
                };
                let _log = file.lock_log().map_err(dom::error)?;
                {
                    use std::io::Write;
                    let mut f = file.file.borrow_mut();
                    let f = f
                        .as_mut()
                        .ok_or_else(|| dom::error("XML output file is closed"))?;
                    f.write_all(&bytes)
                        .and_then(|_| f.flush())
                        .and_then(|_| f.sync_all())
                        .map_err(dom::error)?;
                }
                file.file.borrow_mut().take();
                Ok(Value::Null)
            }
            ("loadXML", [Value::String(source)]) => {
                let base = xslt::file_base(self, "document.xml");
                let loaded = self.xml_load_document(&object, source.to_string(), &base);
                crate::execution::check()?;
                Ok(Value::Bool(loaded))
            }
            ("validate", []) => {
                let mut object = object.borrow_mut();
                let XmlObject::Document(doc) = &mut *object else {
                    unreachable!()
                };
                // validate() returns a separate error object, without replacing parseError.
                let result = validate(doc,false).value();
                crate::execution::check()?;
                Ok(result)
            }
            ("setProperty", [Value::String(name), value]) => {
                // Copy before converting value: name and value may alias the
                // same shared KS string. Do not nest its read locks.
                let name = name.to_string();
                match name.as_str() {
                    "SelectionLanguage" if matches!(value, Value::String(s) if *s.borrow() == "XPath") => {}
                    "SelectionNamespaces" => {
                        let text = properties::text(value)?;
                        // MSXML retains the supplied text even on failure and
                        // clears the old prefix bindings before parsing it.
                        if let XmlObject::Document(d) = &mut *object.borrow_mut() {
                            d.namespaces = text;
                            d.namespace_bindings.clear();
                            d.namespace_bindings = properties::namespaces(&d.namespaces)?;
                        }
                    }
                    "ProhibitDTD" => {
                        let enabled = properties::boolean(value)?;
                        if let XmlObject::Document(d) = &mut *object.borrow_mut() { d.prohibit_dtd = enabled; }
                    }
                    "AllowDocumentFunction" => {
                        let enabled = properties::boolean(value)?;
                        if let XmlObject::Document(d) = &mut *object.borrow_mut() {
                            d.allow_document_function = enabled;
                        }
                    }
                    "AllowXsltScript" => {
                        let enabled = properties::boolean(value)?;
                        if let XmlObject::Document(d) = &mut *object.borrow_mut() { d.allow_xslt_script = enabled; }
                    }
                    _ => {
                        return Err(dom::error(format!(
                            "MSXML setProperty {name} is not supported"
                        )))
                    }
                }
                Ok(Value::Null)
            }
            ("getProperty", [Value::String(name)]) => match name.to_string().as_str() {
                "SelectionLanguage" => Ok(Value::String("XPath".into())),
                "SelectionNamespaces" => match &*object.borrow() {
                    XmlObject::Document(d) => Ok(Value::String(d.namespaces.clone().into())),
                    _ => Err(dom::error("Document expected")),
                },
                "ProhibitDTD" => match &*object.borrow() {
                    XmlObject::Document(d) => Ok(Value::Bool(d.prohibit_dtd)),
                    _ => Err(dom::error("Document expected")),
                },
                "AllowDocumentFunction" => match &*object.borrow() {
                    XmlObject::Document(d) => Ok(Value::Bool(d.allow_document_function)),
                    _ => Err(dom::error("Document expected")),
                },
                "AllowXsltScript" => match &*object.borrow() {
                    XmlObject::Document(d) => Ok(Value::Bool(d.allow_xslt_script)),
                    _ => Err(dom::error("Document expected")),
                },
                _ => Err(dom::error(format!(
                    "MSXML getProperty {name} is not supported"
                ))),
            },
            _ => Err(dom::error(format!(
                "MSXML document {method}: unsupported arguments"
            ))),
        }
    }
}
