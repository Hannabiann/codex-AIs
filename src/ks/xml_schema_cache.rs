//! MSXML schema collections. Ordered namespace entries are immutable after
//! insertion. Readers keep the entry they looked up through validation.
use super::*;
use indexmap::IndexMap;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    OnceLock,
};

pub(super) type Resources = BTreeMap<String, Arc<str>>;
pub(super) type Entries = IndexMap<String, Arc<Entry>>;

pub(in crate::ks::runtime) struct SchemaCache {
    pub(super) legacy: bool,
    pub(super) validate_on_load: bool,
    pub(super) entries: Entries,
}
impl SchemaCache {
    pub(super) fn new(legacy: bool) -> Self {
        Self {
            legacy,
            validate_on_load: true,
            entries: IndexMap::new(),
        }
    }
}
pub(super) enum CompiledSchema {
    Xsd(schema::Schema),
    Xdr(xdr::Schema),
}

pub(in crate::ks::runtime) struct Entry {
    pub(super) legacy: bool,
    namespace: String,
    uri: String,
    source: Arc<str>,
    resources: Resources,
    compiled: OnceLock<CompiledSchema>,
    elements: usize,
    id: String,
    version: String,
}

// URIs are local keys for the libxml2 resolver. Separately prepared schemas
// can be combined without collisions. No external resolution is delegated.
pub(super) fn resource_uri() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("codex-xsd:///{}.xsd", NEXT.fetch_add(1, Ordering::Relaxed))
}

impl Entry {
    pub(super) fn bind(&self, resources: &mut Resources) -> Result<String, Fault> {
        if !resources.contains_key(&self.uri) {
            resources.extend(self.resources.clone());
            resources.insert(self.uri.clone(), self.source.clone());
            if resources.len() > 1024 {
                return Err(dom::error("Schema dependency graph is too large"));
            }
        }
        Ok(self.uri.clone())
    }

    pub(super) fn compiled(&self) -> Result<&CompiledSchema, Fault> {
        if let Some(schema) = self.compiled.get() {
            return Ok(schema);
        }
        // Do not cache failures or cancellations from an individual request.
        let compiled = if self.legacy {
            CompiledSchema::Xdr(xdr::Schema::compile(&self.source, &self.namespace)?)
        } else {
            CompiledSchema::Xsd(schema::Schema::compile(&self.source, &self.resources)?)
        };
        Ok(self.compiled.get_or_init(|| compiled))
    }

    pub(super) fn member(self: &Arc<Self>, key: &str) -> Result<Value, Fault> {
        match key {
            "elements" => Ok(dom::wrap(XmlObject::SchemaElements(self.clone()))),
            "targetNamespace" => Ok(Value::String(self.namespace.clone().into())),
            "version" => Ok(Value::String(self.version.clone().into())),
            "id" => Ok(Value::String(self.id.clone().into())),
            "name" | "namespaceURI" => Ok(Value::String(String::new().into())),
            _ => Err(dom::error(format!("Unsupported schema property {key}"))),
        }
    }

    pub(super) fn elements_member(&self, key: &str) -> Result<Value, Fault> {
        match key {
            "length" => Ok(Value::integer(self.elements as i64)),
            _ => Err(dom::error(format!(
                "Unsupported schema collection property {key}"
            ))),
        }
    }
}

pub(super) fn lookup(handle: &Handle, ns: &str) -> Option<Arc<Entry>> {
    let cache = handle.borrow();
    let XmlObject::Schemas(cache) = &*cache else {
        return None;
    };
    cache.entries.get(ns).cloned()
}

fn add(
    rt: &mut Runtime<'_>,
    handle: &Handle,
    namespace: String,
    source: &Value,
) -> Result<Value, Fault> {
    let (source, origin, resolve) = match source {
        Value::String(path) => {
            let path = path.borrow().clone();
            (rt.xml_file_text(&path)?, path, true)
        }
        Value::Xml(doc) if !Arc::ptr_eq(handle, doc) => {
            let doc = doc.borrow();
            let XmlObject::Document(d) = &*doc else {
                return Err(dom::error("Schema document expected"));
            };
            let tree = d.tree.borrow();
            (
                tree.xml(tree.doc.root(), true),
                d.source_path.clone().unwrap_or_default(),
                d.resolve_externals,
            )
        }
        _ => {
            return Err(dom::error(
                "XMLSchemaCache.add requires an XML document or file",
            ))
        }
    };
    let (legacy, validate, cached) = {
        let obj = handle.borrow();
        let XmlObject::Schemas(cache) = &*obj else {
            unreachable!()
        };
        (
            cache.legacy,
            cache.validate_on_load,
            cache.entries.get(&namespace).cloned(),
        )
    };
    let (prepared, mut resources) = rt.xml_schema_resources(&source, &origin, handle, resolve)?;
    let doc = parse(&prepared).map_err(dom::error)?;
    let root = doc
        .root_element()
        .ok_or_else(|| dom::error("Schema has no root"))?;
    let name = doc.element_name(root).unwrap();
    const XS: &str = "http://www.w3.org/2001/XMLSchema";
    let mut elements = 0;
    let mut text = prepared;
    match (name.namespace.as_deref(), name.local.as_str()) {
        (Some("urn:schemas-microsoft-com:xml-data"), "Schema") if legacy => {}
        (Some(XS), "schema") if !legacy => {
            if doc.attribute(root, "targetNamespace").unwrap_or("") != namespace {
                return Err(dom::error(
                    "Schema target namespace differs from cache namespace",
                ));
            }
            elements = doc
                .children(root)
                .iter()
                .filter(|&&id| {
                    doc.element_name(id)
                        .is_some_and(|n| n.namespace.as_deref() == Some(XS) && n.local == "element")
                })
                .count();
            if let Some(previous) = &cached {
                // MSXML6 adds declarations to the existing namespace. Use
                // xs:include to retain each document's prefixes and defaults.
                let first = previous.bind(&mut resources)?;
                let second = resource_uri();
                resources.insert(second.clone(), text.into());
                let target = if namespace.is_empty() {
                    String::new()
                } else {
                    format!(" targetNamespace=\"{}\"", dom::escape(&namespace, true))
                };
                text = format!("<xs:schema xmlns:xs=\"{XS}\"{target}><xs:include schemaLocation=\"{first}\"/><xs:include schemaLocation=\"{second}\"/></xs:schema>");
                elements += previous.elements;
            }
        }
        _ => {
            return Err(dom::error(
                "Schema format is unavailable in this MSXML generation",
            ))
        }
    }
    let entry = Arc::new(Entry {
        namespace: namespace.clone(),
        legacy,
        resources,
        elements,
        source: text.into(),
        uri: resource_uri(),
        compiled: OnceLock::new(),
        id: doc.attribute(root, "id").unwrap_or("").into(),
        version: doc.attribute(root, "version").unwrap_or("").into(),
    });
    if validate {
        entry.compiled().map_err(dom::error)?;
    }
    crate::execution::check()?;
    let mut obj = handle.borrow_mut();
    let XmlObject::Schemas(cache) = &mut *obj else {
        unreachable!()
    };
    match (cached.as_ref(), cache.entries.get(&namespace)) {
        (None, None) => {}
        (Some(old), Some(current)) if Arc::ptr_eq(old, current) => {}
        _ => return Err(dom::error("Concurrent update of schema namespace")),
    }
    cache.entries.insert(namespace, entry);
    Ok(Value::Null)
}

pub(super) fn call(
    rt: &mut Runtime<'_>,
    handle: &Handle,
    method: &str,
    values: &[Value],
) -> Result<Value, Fault> {
    // Coerce arguments before taking a lock. A KS argument may be this very
    // cache, and Automation objects do not support BSTR conversion here.
    match (method, values) {
        ("add", [ns, source]) => add(rt, handle, properties::text(ns)?, source),
        ("namespaceURI", [index]) => {
            let index = index.number()?;
            if !index.is_finite() || index < 0.0 || index.fract() != 0.0 {
                return Err(dom::error("Invalid schema cache index"));
            }
            let obj = handle.borrow();
            let XmlObject::Schemas(cache) = &*obj else {
                unreachable!()
            };
            cache
                .entries
                .get_index(index as usize)
                .map(|(key, _)| Value::String(key.clone().into()))
                .ok_or_else(|| dom::error("Schema cache index is out of range"))
        }
        ("get" | "remove" | "getSchema", [ns]) => {
            let ns = properties::text(ns)?;
            let mut obj = handle.borrow_mut();
            let XmlObject::Schemas(cache) = &mut *obj else {
                unreachable!()
            };
            if !cache.legacy {
                if method != "getSchema" {
                    return Err(dom::error("XSD cache requires getSchema"));
                }
                let entry = cache
                    .entries
                    .get(&ns)
                    .cloned()
                    .ok_or_else(|| dom::error("Unknown namespace"))?;
                drop(obj);
                entry.compiled()?;
                return Ok(dom::wrap(XmlObject::SchemaInfo(entry)));
            }
            if method == "getSchema" {
                return Err(Fault::api(7010, "Unknown Automation method"));
            }
            if method == "remove" {
                let removed = cache.entries.shift_remove(&ns);
                drop(obj);
                drop(removed);
                return Ok(Value::Null);
            }
            let Some(entry) = cache.entries.get(&ns).cloned() else {
                return Ok(Value::Null);
            };
            drop(obj);
            // The legacy collection returns the schema element, not a document.
            let Value::Xml(doc) = from_source(entry.source.to_string(), false)? else {
                unreachable!()
            };
            member_inner(&doc, "documentElement")
        }
        _ => Err(dom::error(format!(
            "XMLSchemaCache.{method}: unsupported arguments"
        ))),
    }
}
