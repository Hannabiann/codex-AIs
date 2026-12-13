//! XDR declarations keep their own type annotations: unlike XSD, MSXML3
//! exposes these through dataType/nodeTypedValue, including attributes.
use super::*;
use oxml::{Document, NodeId};
use std::collections::HashSet;
const NS: &str = "urn:schemas-microsoft-com:xml-data";
const DT: &str = "urn:schemas-microsoft-com:datatypes";
#[derive(Clone, Default)]
struct Data {
    kind: String,
    values: Vec<String>,
    min: Option<usize>,
    max: Option<usize>,
}
#[derive(Clone)]
enum Term {
    Element(String),
    Group(String, Vec<Particle>),
}
#[derive(Clone)]
struct Particle {
    term: Term,
    min: usize,
    max: usize,
}
#[derive(Clone)]
struct Attribute {
    name: String,
    data: Data,
    required: bool,
    default: Option<String>,
}
struct Element {
    data: Data,
    content: String,
    open: bool,
    particle: Particle,
    attributes: Vec<Attribute>,
}
pub(super) struct Schema {
    namespace: String,
    elements: BTreeMap<String, Element>,
}
fn failure(s: impl ToString) -> Fault {
    dom::error(s.to_string())
}
fn data(doc: &Document, id: NodeId) -> Result<Data, Fault> {
    let node = doc.children(id).iter().copied().find(|i| {
        doc.element_name(*i)
            .is_some_and(|n| n.local == "datatype" && n.namespace.as_deref() == Some(NS))
    });
    let value = |name: &str| {
        doc.attribute_ns(id, Some(DT), name).or_else(|| {
            node.and_then(|n| {
                doc.attribute_ns(n, Some(DT), name)
                    .or_else(|| doc.attribute(n, name))
            })
        })
    };
    let kind = value("type").unwrap_or("").to_string();
    let limit = |name| {
        value(name)
            .map(|s| s.parse::<usize>().map_err(failure))
            .transpose()
    };
    Ok(Data {
        kind,
        values: value("values")
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        min: limit("minLength")?,
        max: limit("maxLength")?,
    })
}
fn particle(doc: &Document, id: NodeId, top: bool) -> Result<Particle, Fault> {
    crate::execution::check()?;
    let name = doc
        .element_name(id)
        .ok_or_else(|| failure("XDR particle missing"))?;
    let bound = |key, default| -> Result<usize, Fault> {
        match doc.attribute(id, key) {
            None => Ok(default),
            Some("*") => Ok(usize::MAX),
            Some(n) => n.parse().map_err(failure),
        }
    };
    let term = if name.local == "element" {
        Term::Element(
            doc.attribute(id, "type")
                .ok_or_else(|| failure("XDR element type missing"))?
                .into(),
        )
    } else {
        let order = doc.attribute(id, "order").unwrap_or("seq");
        if !matches!(order, "seq" | "one" | "many") {
            return Err(failure("Invalid XDR order"));
        }
        let children = doc
            .children(id)
            .iter()
            .copied()
            .filter(|i| {
                doc.element_name(*i).is_some_and(|n| {
                    n.namespace.as_deref() == Some(NS)
                        && matches!(n.local.as_str(), "element" | "group")
                })
            })
            .map(|i| particle(doc, i, false))
            .collect::<Result<Vec<_>, _>>()?;
        Term::Group(order.into(), children)
    };
    let min = if top { 1 } else { bound("minOccurs", 1)? };
    let max = if top { 1 } else { bound("maxOccurs", 1)? };
    if min > 1 || !matches!(max, 1 | usize::MAX) {
        return Err(failure("XDR occurrences require 0/1 and 1/*"));
    }
    Ok(Particle { term, min, max })
}
impl Schema {
    pub(super) fn compile(source: &str, namespace: &str) -> Result<Self, Fault> {
        let doc = parse(source).map_err(failure)?;
        let root = doc.root_element().ok_or_else(|| failure("Empty XDR"))?;
        let mut attributes = BTreeMap::new();
        for &id in doc.children(root) {
            if doc
                .element_name(id)
                .is_some_and(|n| n.local == "AttributeType")
            {
                let name = doc
                    .attribute(id, "name")
                    .ok_or_else(|| failure("XDR attribute name missing"))?;
                attributes.insert(name.to_string(), data(&doc, id)?);
            }
        }
        let mut elements = BTreeMap::new();
        for &id in doc.children(root) {
            if doc
                .element_name(id)
                .is_some_and(|n| n.local == "ElementType")
            {
                let name = doc
                    .attribute(id, "name")
                    .ok_or_else(|| failure("XDR element name missing"))?;
                let mut local = attributes.clone();
                for &a in doc.children(id) {
                    if doc
                        .element_name(a)
                        .is_some_and(|n| n.local == "AttributeType")
                    {
                        local.insert(
                            doc.attribute(a, "name")
                                .ok_or_else(|| failure("XDR attribute name missing"))?
                                .into(),
                            data(&doc, a)?,
                        );
                    }
                }
                let mut attrs = Vec::new();
                for &a in doc.children(id) {
                    if doc.element_name(a).is_some_and(|n| n.local == "attribute") {
                        let name = doc
                            .attribute(a, "type")
                            .ok_or_else(|| failure("XDR attribute type missing"))?;
                        let attr = Attribute {
                            name: name.into(),
                            data: local
                                .get(name)
                                .cloned()
                                .ok_or_else(|| failure("Undeclared XDR attribute type"))?,
                            required: doc.attribute(a, "required") == Some("yes"),
                            default: doc.attribute(a, "default").map(str::to_string),
                        };
                        if attr.data.kind.eq_ignore_ascii_case("id") && attr.default.is_some() {
                            return Err(failure("An ID attribute cannot have a default"));
                        }
                        attrs.push(attr);
                    }
                }
                let data = data(&doc, id)?;
                let content = doc
                    .attribute(id, "content")
                    .unwrap_or(if data.kind.is_empty() {
                        "mixed"
                    } else {
                        "textOnly"
                    })
                    .into();
                let element = Element {
                    data,
                    content,
                    open: doc.attribute(id, "model") != Some("closed"),
                    particle: particle(&doc, id, true)?,
                    attributes: attrs,
                };
                if elements.insert(name.into(), element).is_some() {
                    return Err(failure("Duplicate XDR element declaration"));
                }
            }
        }
        if elements.is_empty() {
            return Err(failure("XDR has no element declarations"));
        }
        Ok(Self {
            namespace: namespace.into(),
            elements,
        })
    }
    pub(super) fn apply(
        &self,
        tree: &mut dom::Tree,
        validate: bool,
        loading: bool,
    ) -> Result<(), Fault> {
        let ids = tree
            .doc
            .descendants()
            .filter(|i| tree.doc.element_name(*i).is_some())
            .collect::<Vec<_>>();
        let mut identifiers = HashSet::new();
        let mut refs = Vec::new();
        for id in ids {
            crate::execution::check()?;
            let name = tree.doc.element_name(id).unwrap().local.to_string();
            let namespace = tree
                .doc
                .element_name(id)
                .unwrap()
                .namespace
                .as_deref()
                .unwrap_or("");
            if namespace != self.namespace {
                continue;
            }
            let Some(decl) = self.elements.get(&name) else {
                if validate {
                    return Err(failure(format!("Undeclared XDR element {name}")));
                } else {
                    continue;
                }
            };
            if decl.content == "textOnly" && !decl.data.kind.is_empty() {
                tree.schema_types.insert(id, decl.data.kind.clone());
            }
            if validate {
                let text = tree.doc.text(id);
                let children = tree
                    .doc
                    .children(id)
                    .iter()
                    .filter_map(|i| tree.doc.element_name(*i).map(|n| n.local.to_string()))
                    .collect::<Vec<_>>();
                if matches!(decl.content.as_str(), "textOnly" | "empty") && !children.is_empty() {
                    return Err(failure("XDR element content is not allowed"));
                }
                if decl.content == "empty" && !text.is_empty() {
                    return Err(failure("XDR empty element contains text"));
                }
                if decl.content=="eltOnly" && tree.doc.children(id).iter().any(|i|matches!(tree.doc.kind(*i),Some(oxml::NodeKind::Text(s)) if !s.trim().is_empty())){return Err(failure("XDR character data is not allowed"));}
                if decl.content == "textOnly" {
                    validate_data(&decl.data, &text, &mut identifiers, &mut refs, loading)?;
                }
                if matches!(decl.content.as_str(), "eltOnly" | "mixed") {
                    let ends = decl.particle.positions(&children, 0)?;
                    if !ends.contains(&children.len()) && !(decl.open && !ends.is_empty()) {
                        return Err(failure("XDR child order or cardinality differs"));
                    }
                }
            }
            for a in &decl.attributes {
                if tree.doc.attribute(id, &a.name).is_none() {
                    if let Some(value) = &a.default {
                        dom::schema_attribute(tree, id, &a.name, value)?;
                    } else if validate && a.required {
                        return Err(failure(format!(
                            "Required XDR attribute {} missing",
                            a.name
                        )));
                    }
                }
                if let Some(aid) = tree
                    .doc
                    .attribute_nodes(id)
                    .iter()
                    .copied()
                    .find(|i| tree.name(*i).1 == a.name)
                {
                    if !a.data.kind.is_empty() {
                        tree.schema_types.insert(aid, a.data.kind.clone());
                    }
                    if validate {
                        validate_data(
                            &a.data,
                            &tree.doc.text(aid),
                            &mut identifiers,
                            &mut refs,
                            loading,
                        )?;
                    }
                }
            }
            if validate && !decl.open {
                for a in tree.doc.attributes(id) {
                    let n = tree.doc.name(a.name).unwrap();
                    if n.namespace.is_none() && !decl.attributes.iter().any(|a| a.name == n.local) {
                        return Err(failure("Undeclared XDR attribute"));
                    }
                }
            }
        }
        if validate && refs.iter().any(|r| !identifiers.contains(r)) {
            return Err(failure("XDR IDREF has no matching ID"));
        }
        Ok(())
    }
}
fn validate_data(
    d: &Data,
    text: &str,
    ids: &mut HashSet<String>,
    refs: &mut Vec<String>,
    loading: bool,
) -> Result<(), Fault> {
    let length = text.encode_utf16().count();
    if d.min.is_some_and(|n| length < n) || d.max.is_some_and(|n| length > n) {
        return Err(failure("XDR length restriction"));
    }
    let kind = d.kind.to_ascii_lowercase();
    if kind.is_empty() || (loading && !dom::schema_type_known(&kind)) {
        return Ok(());
    }
    if matches!(
        kind.as_str(),
        "id" | "idref" | "idrefs" | "nmtoken" | "nmtokens" | "entity" | "entities"
    ) && text.trim().is_empty()
    {
        return Err(failure("Empty XDR name or name list"));
    }
    if kind == "enumeration" {
        if !d.values.iter().any(|v| v == text.trim()) {
            return Err(failure("XDR enumeration restriction"));
        }
    } else {
        dom::schema_lexical(&kind, text)?;
    }
    if kind == "id" && !ids.insert(text.trim().into()) {
        return Err(failure("Duplicate XDR ID"));
    }
    if matches!(kind.as_str(), "idref" | "idrefs") {
        refs.extend(text.split_whitespace().map(str::to_string));
    }
    Ok(())
}
impl Particle {
    fn positions(&self, items: &[String], start: usize) -> Result<HashSet<usize>, Fault> {
        stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            crate::execution::check()?;
            let mut result = HashSet::new();
            let mut current = HashSet::from([start]);
            for times in 0..=self.max.min(items.len() + 1) {
                if times >= self.min {
                    result.extend(&current);
                }
                if current.is_empty() {
                    break;
                }
                let mut next = HashSet::new();
                for pos in &current {
                    next.extend(self.once(items, *pos)?);
                }
                if next == current {
                    if times + 1 >= self.min {
                        result.extend(next);
                    }
                    break;
                }
                current = next;
            }
            Ok(result)
        })
    }
    fn once(&self, items: &[String], start: usize) -> Result<HashSet<usize>, Fault> {
        match &self.term {
            Term::Element(name) => Ok(if items.get(start) == Some(name) {
                HashSet::from([start + 1])
            } else {
                HashSet::new()
            }),
            Term::Group(order, p) if order == "seq" => {
                let mut out = HashSet::from([start]);
                for child in p {
                    let mut next = HashSet::new();
                    for at in out {
                        next.extend(child.positions(items, at)?);
                    }
                    out = next;
                }
                Ok(out)
            }
            Term::Group(order, p) => {
                let mut out = HashSet::new();
                for child in p {
                    out.extend(child.positions(items, start)?);
                }
                if order == "many" {
                    let mut todo = out.iter().copied().collect::<Vec<_>>();
                    out.insert(start);
                    while let Some(at) = todo.pop() {
                        for child in p {
                            for end in child.positions(items, at)? {
                                if out.insert(end) {
                                    todo.push(end);
                                }
                            }
                        }
                    }
                }
                Ok(out)
            }
        }
    }
}
