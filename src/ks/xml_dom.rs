//! MSXML node views. A view pins the tree generation, not a serialized copy.
//! Locks cover a single tree operation; they are never held while calling KS.
use super::*;
use oxml::{NodeId, NodeKind};
use std::collections::{HashMap, HashSet};
use std::sync::{MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};
#[path = "xml_dom_extra.rs"]
mod extra;
#[path = "xml_dtd.rs"]
mod dtd;
#[path = "xml_declarations.rs"]
mod declarations;
#[path = "xml_datatypes.rs"]
mod datatypes;
pub(super) use dtd::{contains as contains_dtd, parse as parse_dtd};
pub(super) use declarations::interface_name;

pub(super) type TreeHandle = Arc<TreeStorage>;
pub(super) type NodeHandle = Arc<crate::ks::shared_cell::Cell<Node>>;
pub(super) struct TreeStorage {
    frozen: std::sync::atomic::AtomicUsize,
    data: crate::ks::shared_cell::Cell<Tree>,
    // String coercion can run inside another operation holding `data`.
    // DTD interface names therefore cannot acquire the DOM lock again.
    interfaces: crate::ks::shared_cell::Cell<HashMap<NodeId, &'static str>>,
    // Weak registrations avoid document -> node -> document ownership cycles.
    views: crate::ks::shared_cell::Cell<
        HashMap<NodeId, Vec<Weak<crate::ks::shared_cell::Cell<Node>>>>,
    >,
}
impl TreeStorage {
    pub fn borrow(&self) -> MutexGuard<'_, Tree> {
        self.data.borrow()
    }
    pub fn borrow_mut(&self) -> MutexGuard<'_, Tree> {
        self.data.borrow_mut()
    }
}
pub(super) fn tree_handle(tree: Tree) -> TreeHandle {
    let interfaces = tree.special.iter().filter_map(|(id, (kind, _, _))|
        declarations::type_name(*kind).map(|name| (*id, name))).collect();
    Arc::new(TreeStorage {
        frozen: std::sync::atomic::AtomicUsize::new(0),
        data: crate::ks::shared_cell::Cell::new(tree),
        interfaces: crate::ks::shared_cell::Cell::new(interfaces),
        views: crate::ks::shared_cell::Cell::new(HashMap::new()),
    })
}
// Ordinary XML operations share this read barrier and still lock only their
// own trees. A transfer takes it exclusively to rebind every old interface
// atomically. No KS callback, file I/O or database work runs under a write guard.
static MOVEMENT: RwLock<()> = RwLock::new(());
pub(super) struct FrozenTree(TreeHandle);
impl Drop for FrozenTree {
    fn drop(&mut self) {
        self.0
            .frozen
            .fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}
pub(super) fn freeze(object: &Handle) -> Result<FrozenTree, Fault> {
    let _gate = MOVEMENT.write().unwrap_or_else(|e| e.into_inner());
    let n = context(object).ok_or_else(|| error("XML stylesheet document expected"))?;
    if n.id != n.tree.borrow().doc.root() {
        return Err(error("XSLTemplate stylesheet must be a document"));
    }
    n.tree
        .frozen
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    Ok(FrozenTree(n.tree))
}
pub(super) fn check_writable(object: &Handle) -> Result<(), Fault> {
    let location = context(object).or_else(|| {
        let o = object.borrow();
        match &*o {
            XmlObject::Nodes(list) => match &list.selection {
                Collection::Children(n) | Collection::Attributes(n) | Collection::Declarations(n, _) => {
                    Some(n.borrow().clone())
                }
                _ => None,
            },
            _ => None,
        }
    });
    if let Some(n) = location {
        if n.tree.frozen.load(std::sync::atomic::Ordering::Acquire) > 0 {
            return Err(error("Stylesheet document is read-only while used by an XSLTemplate"));
        }
        let t = n.tree.borrow();
        if !t.special.is_empty() {
            let mut at = Some(n.id);
            while let Some(id) = at {
                if t.special.contains_key(&id) {
                    return Err(error("DTD declarations and entity contents are read-only"));
                }
                at = t.parent(id);
            }
        }
    }
    Ok(())
}
pub(super) fn is_mutation(method: &str) -> bool {
    matches!(
        method,
        "load"
            | "loadXML"
            | "appendChild"
            | "insertBefore"
            | "replaceChild"
            | "removeChild"
            | "setAttribute"
            | "removeAttribute"
            | "setAttributeNode"
            | "removeAttributeNode"
            | "setNamedItem"
            | "removeNamedItem"
            | "removeQualifiedItem"
            | "appendData"
            | "deleteData"
            | "insertData"
            | "replaceData"
            | "splitText"
            | "normalize"
    )
}
pub(super) fn read_guard() -> RwLockReadGuard<'static, ()> {
    MOVEMENT.read().unwrap_or_else(|e| e.into_inner())
}
// XSLT takes one coherent copy of its input and all node parameters. No C
// transformation, file access, KS call or stylesheet mutex is entered here.
pub(super) fn snapshot_guard() -> RwLockWriteGuard<'static, ()> {
    MOVEMENT.write().unwrap_or_else(|e| e.into_inner())
}
pub(super) enum OperationGuard {
    Read {
        _guard: RwLockReadGuard<'static, ()>,
    },
    Move {
        _guard: RwLockWriteGuard<'static, ()>,
    },
}
pub(super) fn operation_guard(object: &Handle, method: &str, values: &[Value]) -> OperationGuard {
    let read = read_guard();
    if extra::exclusive(method) {
        drop(read);
        return OperationGuard::Move {
            _guard: MOVEMENT.write().unwrap_or_else(|e| e.into_inner()),
        };
    }
    if matches!(method, "appendChild" | "insertBefore" | "replaceChild") {
        if let (Some(target), Some(Value::Xml(other))) = (context(object), values.first()) {
            if context(other).is_some_and(|n| !Arc::ptr_eq(&target.tree, &n.tree)) {
                drop(read);
                return OperationGuard::Move {
                    _guard: MOVEMENT.write().unwrap_or_else(|e| e.into_inner()),
                };
            }
        }
    }
    OperationGuard::Read { _guard: read }
}
pub(super) fn property_guard(object: &Handle, key: &str) -> OperationGuard {
    let read = read_guard();
    let exclusive = matches!(key, "documentElement" | "dataType")
        || context(object).is_some_and(|n| matches!(n.tree.borrow().kind(n.id), 7 | 8));
    if exclusive {
        drop(read);
        OperationGuard::Move {
            _guard: MOVEMENT.write().unwrap_or_else(|e| e.into_inner()),
        }
    } else {
        OperationGuard::Read { _guard: read }
    }
}
pub(super) fn schema_lexical(name:&str,text:&str)->Result<(),Fault>{datatypes::check_lexical(name,text,true)}
pub(super) fn schema_type_known(name:&str)->bool{datatypes::known(name)}
pub(super) fn schema_attribute(tree:&mut Tree,id:NodeId,name:&str,value:&str)->Result<(),Fault>{
    let attr=extra::put_attribute(tree,id,&(name.into(),name.into(),String::new(),String::new()),value)?;
    tree.default_attributes.insert(attr);tree.default_values.insert(attr,value.into());Ok(())
}
pub(super) fn schema_defaults(tree:&mut Tree,source:&str)->Result<(),Fault>{
    if source.is_empty(){return Ok(());}
    let doc=oxml::parse(source).map_err(error)?;
    let elements=tree.doc.descendants().filter(|i|tree.kind(*i)==1).collect::<Vec<_>>();
    for node in doc.descendants().filter(|i|doc.element_name(*i).is_some_and(|n|matches!(n.local.as_str(),"attribute"|"type"))){
        let i=doc.attribute(node,"element").ok_or_else(||error("Default attribute index missing"))?.parse::<usize>().map_err(error)?;
        let id=*elements.get(i).ok_or_else(||error("Default attribute element missing"))?;
        let name=doc.attribute(node,"name").unwrap_or("");let ns=doc.attribute(node,"namespace").unwrap_or("");let prefix=doc.attribute(node,"prefix").unwrap_or("");
        if doc.element_name(node).unwrap().local=="type" {
            let target=if name.is_empty(){Some(id)}else{tree.doc.attribute_nodes(id).iter().copied().find(|i|{let n=tree.name(*i);n.1==name&&n.3==ns})};
            if let Some(id)=target{tree.schema_types.insert(id,doc.text(node));}continue;
        }
        if tree.doc.attribute_ns(id,(!ns.is_empty()).then_some(ns),name).is_some(){continue;}
        let qualified=if prefix.is_empty(){name.into()}else{format!("{prefix}:{name}")};
        // MSXML normalizes each whitespace character when materializing
        // an XSD default, including character references from the schema.
        let value=doc.text(node).replace(['\t','\r','\n'], " ");
        let attr=extra::put_attribute(tree,id,&(qualified,name.into(),prefix.into(),ns.into()),&value)?;
        tree.default_attributes.insert(attr);tree.default_values.insert(attr,value);
    }
    Ok(())
}
pub(super) fn set_root(object: &Handle, value: &Value) -> Result<(), Fault> {
    let n = context(object).ok_or_else(|| error("Document expected"))?;
    let Value::Xml(root) = value else {
        return Err(error("Root element expected"));
    };
    let other = context(root).ok_or_else(|| error("Root element expected"))?;
    if other.tree.borrow().kind(other.id) != 1 || n.tree.borrow().kind(n.id) != 9 {
        return Err(error("Root element expected"));
    }
    let old = n.tree.borrow().doc.root_element();
    if let Some(old) = old {
        call(
            &n,
            "replaceChild",
            &[value.clone(), node(&n.owner, &n.tree, Some(old))],
        )?;
    } else {
        call(&n, "appendChild", &[value.clone()])?;
    }
    Ok(())
}
#[derive(Clone)]
pub(super) struct Tree {
    pub doc: oxml::Document,
    cdata: HashSet<NodeId>,
    explicit_empty: HashSet<NodeId>,
    // Stripped whitespace belongs to the preceding node (or the opening
    // element), and moves with it. It is not a request to indent every child.
    space_after: HashSet<NodeId>,
    space_start: HashSet<NodeId>,
    // MSXML3 retains a typed Automation date even when its XML text is less
    // precise. Store a value copy, never an alias of the KS Date object.
    date_values: HashMap<NodeId, (String, crate::ks::date::Date)>,
    untyped_values: HashMap<NodeId, String>,
    pub(super) schema_types: HashMap<NodeId,String>,
    pub preserve: bool,
    pub legacy_datatypes: bool,
    scratch: Option<NodeId>,
    declaration: Option<(NodeId, String, String)>,
    names: HashMap<NodeId, (String, String, String, String)>,
    fragments: HashSet<NodeId>,
    detached_attributes: HashSet<NodeId>,
    attribute_order: HashMap<NodeId, Vec<NodeId>>,
    special: HashMap<NodeId, (usize, String, String)>,
    dtd: declarations::Declarations,
    default_attributes: HashSet<NodeId>,
    default_values: HashMap<NodeId, String>,
    raw_attributes: HashMap<NodeId, (String, String)>,
    pub(super) dtd_resources: BTreeMap<String, String>,
}
#[derive(Clone)]
pub(in crate::ks::runtime) struct Node {
    pub owner: Handle,
    pub(super) tree: TreeHandle,
    pub id: NodeId,
}
pub(super) enum Selection {
    Children(NodeId),
    Attributes(NodeId),
    Declarations(NodeId, usize),
    Fixed(Vec<NodeId>),
}
pub(in crate::ks::runtime) struct Nodes {
    selection: Collection,
    cursor: usize,
}
enum Collection {
    Children(NodeHandle),
    Attributes(NodeHandle),
    Declarations(NodeHandle, usize),
    Fixed(Vec<NodeHandle>),
}
pub(super) fn error(message: impl std::fmt::Display) -> Fault {
    Fault::api(7075, format!("MSXML: {message}"))
}
pub(super) fn wrap(object: XmlObject) -> Value {
    Value::Xml(Arc::new(crate::ks::shared_cell::Cell::new(object)))
}
fn string(s: impl Into<String>) -> Value {
    Value::String(properties::ks_text(s.into()).into())
}
fn number(n: usize) -> Value {
    Value::numeric(n as f64)
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum XmlFormat {
    Compact,
    File,
    Automation,
}

impl Tree {
    pub fn file_xml(&self) -> String {
        let mut xml = self.xml(self.doc.root(), true);
        if let Some((_, normalized, original)) = &self.declaration {
            xml = xml.replacen(
                &format!("<?xml {normalized}?>"),
                &format!("<?xml {original}?>"),
                1,
            );
        }
        xml
    }
    pub fn new(doc: oxml::Document, source: &str, preserve: bool) -> Self {
        let source = if source.contains('\r') {
            std::borrow::Cow::Owned(source.replace("\r\n", "\n").replace('\r', "\n"))
        } else { std::borrow::Cow::Borrowed(source) };
        let explicit_empty = doc.nodes().filter(|id| {
            matches!(doc.kind(*id), Some(NodeKind::Element { .. })) && doc.children(*id).is_empty()
                && doc.range(*id).and_then(|r| source.get(r)).is_some_and(|s| !s.ends_with("/>"))
        }).collect();
        let mut tree = Self {
            doc,
            cdata: HashSet::new(),
            explicit_empty,
            space_after: HashSet::new(),
            space_start: HashSet::new(),
            date_values: HashMap::new(),
            untyped_values: HashMap::new(),
            schema_types: HashMap::new(),
            preserve,
            legacy_datatypes: false,
            scratch: None,
            declaration: None,
            names: HashMap::new(),
            fragments: HashSet::new(),
            detached_attributes: HashSet::new(),
            attribute_order: HashMap::new(),
            special: HashMap::new(),
            dtd: declarations::Declarations::default(),
            default_attributes: HashSet::new(),
            default_values: HashMap::new(),
            raw_attributes: HashMap::new(),
            dtd_resources: BTreeMap::new(),
        };
        tree.strip_whitespace();
        tree
    }
    fn strip_whitespace(&mut self) {
        let tree = self;
        let ids: Vec<_> = tree.doc.nodes().collect();
        for id in ids {
            if !tree.preserve
                && matches!(tree.doc.kind(id),Some(NodeKind::Text(t)) if t.trim().is_empty())
                && !tree.cdata.contains(&id)
            {
                // xml:space overrides the document default.
                let mut at = tree.doc.parent(id);
                let mut keep = false;
                while let Some(p) = at {
                    if let Some(v) = tree.doc.attribute_ns(
                        p,
                        Some("http://www.w3.org/XML/1998/namespace"),
                        "space",
                    ) {
                        keep = v == "preserve";
                        break;
                    }
                    at = tree.doc.parent(p);
                }
                if !keep {
                    if let Some(parent) = tree.doc.parent(id) {
                        let children = tree.doc.children(parent);
                        let previous = children.iter().position(|c| *c == id)
                            .and_then(|pos| pos.checked_sub(1)).and_then(|pos| children.get(pos)).copied();
                        if let Some(previous) = previous { tree.space_after.insert(previous); }
                        else { tree.space_start.insert(parent); }
                    }
                    let _ = tree.doc.detach(id);
                }
            }
        }
    }
    fn scratch(&mut self) -> Result<NodeId, Fault> {
        if let Some(id) = self.scratch {
            return Ok(id);
        }
        let parent = self.doc.root_element().unwrap_or(self.doc.root());
        let id = self
            .doc
            .append_element(parent, None, "scratch")
            .map_err(error)?;
        self.doc.detach(id).map_err(error)?;
        self.scratch = Some(id);
        Ok(id)
    }
    fn text(&self, id: NodeId) -> String {
        if self.special.get(&id).is_some_and(|s| s.0 == 10) { return String::new(); }
        if let Some((n, _, text)) = &self.declaration {
            if *n == id {
                return text.clone();
            }
        }
        match self.doc.kind(id) {
            Some(NodeKind::Comment(s)) => s.into(),
            Some(NodeKind::ProcessingInstruction { data, .. }) => data.into(),
            Some(NodeKind::Attr(a)) if a.value.contains('\r') => {
                a.value.replace("\r\n", "\n").replace('\r', "\n")
            }
            _ => self.doc.text(id),
        }
    }
    pub fn parse(source: &str, preserve: bool) -> Result<Self, String> {
        let mut doc = super::parse(source)?;
        // oxml's XPath model coalesces text and CDATA. Preserve MSXML's distinct
        // DOM nodes by substituting private PIs only after validating the input.
        let mut marker = "codex-cdata".to_owned();
        while source.contains(&marker) {
            marker.push('x');
        }
        let mut values = Vec::new();
        let mut transformed = String::new();
        let mut rest = source;
        if source.contains("<![CDATA[") || source.contains("&#") {
            while let Some(i) = rest.find('<') {
                preserve_referenced_space(&rest[..i], &marker, &mut values, &mut transformed)?;
                rest = &rest[i..];
                let (skip, end) = if rest.starts_with("<!--") {
                    (4, "-->")
                } else if rest.starts_with("<?") {
                    (2, "?>")
                } else if rest.starts_with("<![CDATA[") {
                    (9, "]]>")
                } else {
                    (1, ">")
                };
                let j = if skip == 1 {
                    let mut quote = None;
                    rest.char_indices()
                        .skip(1)
                        .find_map(|(i, c)| {
                            if let Some(q) = quote {
                                if c == q {
                                    quote = None;
                                }
                            } else if c == '\'' || c == '"' {
                                quote = Some(c);
                            } else if c == '>' {
                                return Some(i);
                            }
                            None
                        })
                        .ok_or("Unclosed XML token")?
                } else {
                    rest[skip..].find(end).ok_or("Unclosed XML token")? + skip
                };
                if skip == 9 {
                    values.push((rest[9..j].to_owned(), true));
                    transformed.push_str(&format!("<?{marker} {}?>", values.len() - 1));
                } else {
                    transformed.push_str(&rest[..j + end.len()]);
                }
                rest = &rest[j + end.len()..];
            }
            preserve_referenced_space(rest, &marker, &mut values, &mut transformed)?;
        }
        if !values.is_empty() {
            doc = super::parse(&transformed)?;
        }
        let mut tree = Self::new(doc, if values.is_empty() { source } else { &transformed }, preserve);
        let placeholders: Vec<_> = tree
            .doc
            .nodes()
            .filter_map(|id| match tree.doc.kind(id) {
                Some(NodeKind::ProcessingInstruction { target, data }) if target == marker => {
                    data.parse::<usize>().ok().map(|i| (id, i))
                }
                _ => None,
            })
            .collect();
        for (old, i) in placeholders {
            let parent = tree.doc.parent(old).ok_or("CDATA outside document")?;
            let pos = tree
                .doc
                .children(parent)
                .iter()
                .position(|x| *x == old)
                .unwrap();
            let id = tree
                .doc
                .append_text(parent, &values[i].0)
                .map_err(|e| e.to_string())?;
            tree.doc
                .insert_at(parent, pos, id)
                .map_err(|e| e.to_string())?;
            tree.doc.detach(old).map_err(|e| e.to_string())?;
            if tree.space_after.remove(&old) { tree.space_after.insert(id); }
            if values[i].1 {
                tree.cdata.insert(id);
            }
        }
        tree.set_declaration(source)?;
        Ok(tree)
    }
    fn set_declaration(&mut self, source: &str) -> Result<(), String> {
        let tree = self;
        let prolog = source.trim_start_matches('\u{feff}');
        if prolog.starts_with("<?xml ") {
            let end = prolog.find("?>").ok_or("Invalid XML declaration")?;
            let attrs = super::parse(&format!("<n {}/>", &prolog[6..end]))?;
            let r = attrs.root_element().unwrap();
            let mut text = format!(
                "version=\"{}\"",
                attrs.attribute(r, "version").unwrap_or("1.0")
            );
            if let Some(s) = attrs.attribute(r, "standalone") {
                text.push_str(&format!(" standalone=\"{s}\""));
            }
            let root = tree.doc.root();
            let id = tree
                .doc
                .append_pi(root, "codex-declaration", "")
                .map_err(|e| e.to_string())?;
            tree.doc.insert_at(root, 0, id).map_err(|e| e.to_string())?;
            tree.declaration = Some((id, text, prolog[6..end].to_owned()));
        }
        Ok(())
    }
    pub(super) fn ids(&self, selection: &Selection) -> Vec<NodeId> {
        if let Selection::Attributes(parent) = selection {
            if let Some(ids) = self.dtd.attributes.get(parent) { return ids.clone(); }
            if let Some(order) = self.attribute_order.get(parent) {
                return order
                    .iter()
                    .copied()
                    .filter(|id| self.doc.parent(*id) == Some(*parent) && self.kind(*id) == 2)
                    .collect();
            }
        }
        match selection {
            Selection::Children(n) => self.children(*n).to_vec(),
            Selection::Declarations(n, kind) => self.children(*n).iter().copied().filter(|id| self.kind(*id) == *kind).collect(),
            Selection::Attributes(n) => self
                .doc
                .namespace_nodes(*n)
                .iter()
                .filter(|id| {
                    !matches!(
                        self.doc.kind(**id),
                        Some(NodeKind::Namespace { prefix: "xml", .. })
                    )
                })
                .chain(self.doc.attribute_nodes(*n))
                .copied()
                .collect(),
            Selection::Fixed(ids) => ids.clone(),
        }
    }
    pub(super) fn name(&self, id: NodeId) -> (String, String, String, String) {
        if let Some((_, name, _)) = self.special.get(&id) { return (name.clone(), name.clone(), String::new(), String::new()); }
        if self.fragments.contains(&id) {
            return (
                "#document-fragment".into(),
                String::new(),
                String::new(),
                String::new(),
            );
        }
        if let Some(name) = self.names.get(&id) {
            return name.clone();
        }
        if self.declaration.as_ref().is_some_and(|(n, _, _)| *n == id) {
            return ("xml".into(), "xml".into(), String::new(), String::new());
        }
        let name_id = match self.doc.kind(id) {
            Some(NodeKind::Element { name, .. }) => Some(name),
            Some(NodeKind::Attr(a)) => Some(a.name),
            Some(NodeKind::Root) => {
                return (
                    "#document".into(),
                    String::new(),
                    String::new(),
                    String::new(),
                )
            }
            Some(NodeKind::Text(_)) => {
                return (
                    if self.cdata.contains(&id) {
                        "#cdata-section"
                    } else {
                        "#text"
                    }
                    .into(),
                    String::new(),
                    String::new(),
                    String::new(),
                )
            }
            Some(NodeKind::Comment(_)) => {
                return (
                    "#comment".into(),
                    String::new(),
                    String::new(),
                    String::new(),
                )
            }
            Some(NodeKind::ProcessingInstruction { target, .. }) => {
                return (target.into(), target.into(), String::new(), String::new())
            }
            Some(NodeKind::Namespace { prefix, .. }) => {
                return (
                    if prefix.is_empty() {
                        "xmlns".into()
                    } else {
                        format!("xmlns:{prefix}")
                    },
                    prefix.into(),
                    "xmlns".into(),
                    "http://www.w3.org/2000/xmlns/".into(),
                )
            }
            _ => None,
        };
        let Some(n) = name_id.and_then(|n| self.doc.name(n)) else {
            return Default::default();
        };
        let prefix = name_id.and_then(|n| self.doc.prefix(n)).unwrap_or("");
        (
            if prefix.is_empty() {
                n.local.clone()
            } else {
                format!("{prefix}:{}", n.local)
            },
            n.local.clone(),
            prefix.into(),
            n.namespace.clone().unwrap_or_default(),
        )
    }
    fn kind(&self, id: NodeId) -> usize {
        if let Some((kind, _, _)) = self.special.get(&id) { return *kind; }
        if self.fragments.contains(&id) {
            return 11;
        }
        match self.doc.kind(id) {
            Some(NodeKind::Root) => 9,
            Some(NodeKind::Element { .. }) => 1,
            Some(NodeKind::Attr(_) | NodeKind::Namespace { .. }) => 2,
            Some(NodeKind::Text(_)) => {
                if self.cdata.contains(&id) {
                    4
                } else {
                    3
                }
            }
            Some(NodeKind::Comment(_)) => 8,
            Some(NodeKind::ProcessingInstruction { .. }) => 7,
            _ => 0,
        }
    }
    fn attr(&self, id: NodeId, name: &str) -> Option<NodeId> {
        self.ids(&Selection::Attributes(id))
            .into_iter()
            .find(|n| self.name(*n).0 == name)
    }
    fn serialize(
        &self,
        id: NodeId,
        depth: usize,
        format: XmlFormat,
        scope: &BTreeMap<String, String>,
        out: &mut String,
    ) {
        if self.fragments.contains(&id) {
            for child in self.doc.children(id) {
                self.serialize(*child, depth, format, scope, out);
            }
            return;
        }
        // Iterative parser already bounds depth. Avoid unbounded native recursion
        // for programmatically assembled trees as well.
        stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            self.serialize_inner(id, depth, format, scope, out)
        });
    }
    fn serialize_inner(
        &self,
        id: NodeId,
        depth: usize,
        format: XmlFormat,
        scope: &BTreeMap<String, String>,
        out: &mut String,
    ) {
        if let Some((_, _, raw)) = self.special.get(&id) { out.push_str(raw); return; }
        if let Some((n, text, _)) = &self.declaration {
            if *n == id {
                out.push_str("<?xml ");
                out.push_str(text);
                out.push_str("?>");
                return;
            }
        }
        match self.doc.kind(id) {
            Some(NodeKind::Root) => {
                for (i, &child) in self.doc.children(id).iter().enumerate() {
                    self.serialize(child, depth, format, scope, out);
                    if matches!(self.kind(child), 7 | 8)
                        || (self.kind(child) == 10 && !self.preserve)
                        || (!self.preserve
                            && i + 1 < self.doc.children(id).len()
                            && self.kind(child) == 1)
                    {
                        out.push_str("\r\n");
                    }
                }
            }
            Some(NodeKind::Element { .. }) => {
                let name = self.name(id).0;
                out.push('<');
                out.push_str(&name);
                let mut scope = scope.clone();
                let attributes = self.ids(&Selection::Attributes(id));
                let mut explicit = HashSet::new();
                for &a in &attributes {
                    if self.default_attributes.contains(&a) { continue; }
                    if let Some(NodeKind::Namespace { prefix, uri }) = self.doc.kind(a) {
                        if prefix == "xml" {
                            continue;
                        }
                        explicit.insert(prefix.to_owned());
                        scope.insert(prefix.into(), uri.into());
                    }
                }
                let mut automatic: HashMap<NodeId, String> = HashMap::new();
                for node in std::iter::once(id).chain(attributes.iter().copied())
                {
                    if self.default_attributes.contains(&node) || matches!(self.doc.kind(node), Some(NodeKind::Namespace { .. })) { continue; }
                    let (_, _, prefix, uri) = self.name(node);
                    if node != id && prefix.is_empty() {
                        continue;
                    }
                    if prefix == "xml"
                        || explicit.contains(&prefix)
                        || (!prefix.is_empty() && uri.is_empty())
                    {
                        continue;
                    }
                    if scope.get(&prefix).map(String::as_str).unwrap_or("") != uri {
                        namespace(automatic.entry(node).or_default(), &prefix, &uri);
                        scope.insert(prefix, uri);
                    }
                }
                for &a in &attributes {
                    if let Some(NodeKind::Namespace { prefix, uri }) = self.doc.kind(a) {
                        namespace(out, prefix, uri);
                        continue;
                    }
                    if self.default_attributes.contains(&a) { continue; }
                    if let Some(ns) = automatic.remove(&id) { out.push_str(&ns); }
                    if let Some(ns) = automatic.remove(&a) { out.push_str(&ns); }
                    out.push(' ');
                    out.push_str(&self.name(a).0);
                    out.push_str("=\"");
                    if let Some((raw, old)) = self.raw_attributes.get(&a).filter(|(_, old)| *old == self.doc.text(a)) {
                        let _ = old; out.push_str(raw);
                    } else { out.push_str(&self.attribute_xml(a, format)); }
                    out.push('"');
                }
                if let Some(ns) = automatic.remove(&id) { out.push_str(&ns); }
                let children = self.doc.children(id);
                if children.is_empty() && !self.explicit_empty.contains(&id) {
                    out.push_str("/>");
                    return;
                }
                out.push('>');
                let mut indent = format != XmlFormat::Compact && self.space_start.contains(&id);
                for &child in children {
                    if indent {
                        out.push_str("\r\n");
                        out.push_str(&"\t".repeat(depth + 1));
                    }
                    self.serialize(child, depth + 1, format, &scope, out);
                    indent = format != XmlFormat::Compact && self.space_after.contains(&child);
                }
                if indent {
                    out.push_str("\r\n");
                    out.push_str(&"\t".repeat(depth));
                }
                out.push_str("</");
                out.push_str(&name);
                out.push('>');
            }
            Some(NodeKind::Text(s)) if self.cdata.contains(&id) => {
                out.push_str("<![CDATA[");
                out.push_str(s);
                out.push_str("]]>");
            }
            Some(NodeKind::Text(s)) => out.push_str(&escape(s, false)),
            Some(NodeKind::Comment(s)) => {
                out.push_str("<!--");
                out.push_str(s);
                out.push_str("-->");
            }
            Some(NodeKind::ProcessingInstruction { target, data }) => {
                out.push_str("<?");
                out.push_str(target);
                if !data.is_empty() {
                    out.push(' ');
                    out.push_str(data);
                }
                out.push_str("?>");
            }
            Some(NodeKind::Attr(_) | NodeKind::Namespace { .. }) => {
                out.push_str(&self.name(id).0);
                out.push_str("=\"");
                out.push_str(&self.attribute_xml(id, format));
                out.push('"');
            }
            _ => {}
        }
    }
    fn attribute_xml(&self, id: NodeId, format: XmlFormat) -> String {
        // The Automation xml property and the lossless serialization used
        // for validation differ for whitespace inside attributes.
        if format != XmlFormat::Automation { return escape(&self.doc.text(id), true); }
        let value = self.text(id);
        let escaped = escape(&value, true);
        if !value.contains(['\n', '\t']) { return escaped; }
        let escaped = escaped.replace("&#x9;", "\t");
        if self.legacy_datatypes { escaped.replace("&#xA;", "\r\n") } else { escaped }
    }
    pub fn xml(&self, id: NodeId, document: bool) -> String {
        self.formatted_xml(id, document, XmlFormat::File)
    }
    fn formatted_xml(&self, id: NodeId, document: bool, format: XmlFormat) -> String {
        let mut s = String::new();
        self.serialize(id, 0, format, &BTreeMap::new(), &mut s);
        if document && (!self.preserve || self.legacy_datatypes) && !s.is_empty() && !s.ends_with("\r\n") {
            s.push_str("\r\n");
        }
        s
    }
}
// MSXML retains whitespace written with character references even when
// preserveWhiteSpace is false. Protect the complete text run during stripping,
// so adjacent references do not become separate DOM text nodes.
fn preserve_referenced_space(
    text: &str,
    marker: &str,
    values: &mut Vec<(String, bool)>,
    out: &mut String,
) -> Result<(), String> {
    if text.contains("&#") {
        let doc = super::parse(&format!("<n>{text}</n>"))?;
        let decoded = doc.text(doc.root());
        if decoded
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
        {
            values.push((decoded, false));
            out.push_str(&format!("<?{marker} {}?>", values.len() - 1));
            return Ok(());
        }
    }
    out.push_str(text);
    Ok(())
}
fn namespace(out: &mut String, prefix: &str, uri: &str) {
    out.push_str(" xmlns");
    if !prefix.is_empty() {
        out.push(':');
        out.push_str(prefix);
    }
    out.push_str("=\"");
    out.push_str(&escape(uri, true));
    out.push('"');
}
pub(super) fn escape(s: &str, attr: bool) -> String {
    let s = s
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    if attr {
        s.replace('"', "&quot;")
            .replace('\r', "&#xD;")
            .replace('\n', "&#xA;")
            .replace('\t', "&#x9;")
    } else {
        s.replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\n', "\r\n")
    }
}
pub(super) fn node(owner: &Handle, tree: &TreeHandle, id: Option<NodeId>) -> Value {
    id.map(|id| wrap(XmlObject::Node(anchor(owner, tree, id))))
        .unwrap_or(Value::Null)
}
fn anchor(owner: &Handle, tree: &TreeHandle, id: NodeId) -> NodeHandle {
    let handle = Arc::new(crate::ks::shared_cell::Cell::new(Node {
        owner: owner.clone(),
        tree: tree.clone(),
        id,
    }));
    let mut views = tree.views.borrow_mut();
    let entry = views.entry(id).or_default();
    entry.retain(|v| v.strong_count() != 0);
    entry.push(Arc::downgrade(&handle));
    handle
}
fn nodes(n: &Node, selection: Selection) -> Value {
    wrap(XmlObject::Nodes(Nodes {
        selection: match selection {
            Selection::Children(id) => Collection::Children(anchor(&n.owner, &n.tree, id)),
            Selection::Attributes(id) => Collection::Attributes(anchor(&n.owner, &n.tree, id)),
            Selection::Declarations(id, kind) => Collection::Declarations(anchor(&n.owner, &n.tree, id), kind),
            Selection::Fixed(ids) => Collection::Fixed(
                ids.into_iter()
                    .map(|id| anchor(&n.owner, &n.tree, id))
                    .collect(),
            ),
        },
        cursor: 0,
    }))
}
pub(super) fn context(object: &Handle) -> Option<Node> {
    match &*object.borrow() {
        XmlObject::Document(d) => {
            let tree = d.tree.clone();
            let id = tree.borrow().doc.root();
            Some(Node {
                owner: object.clone(),
                tree,
                id,
            })
        }
        XmlObject::Node(n) => Some(n.borrow().clone()),
        XmlObject::DocumentView(target) => context(target),
        _ => None,
    }
}

// IXSLProcessor accepts XPath selections, but not the DOM's live child/attribute
// collection interfaces. Keep node handles, not XML copies: values remain live.
pub(super) fn xslt_parameter_nodes(object: &Handle) -> Result<Vec<Handle>, Fault> {
    if context(object).is_some() {
        return Ok(vec![object.clone()]);
    }
    let o = object.borrow();
    if let XmlObject::Nodes(Nodes {
        selection: Collection::Fixed(nodes),
        ..
    }) = &*o
    {
        return Ok(nodes
            .iter()
            .map(|n| {
                Arc::new(crate::ks::shared_cell::Cell::new(XmlObject::Node(
                    n.clone(),
                )))
            })
            .collect());
    }
    Err(error(
        "XSLT parameter requires an XML node or XPath selection",
    ))
}

pub(super) struct XsltView {
    pub owner_xml: String,
    pub detached: Option<(NodeId, String)>,
    pub path: String,
}
impl Tree {
    // Do not add display indentation: XPath positions must address the same
    // text, comment and processing-instruction nodes as the original DOM.
    pub fn xslt_xml(&self) -> String {
        if !self.special.is_empty() { return self.expanded().xslt_xml(); }
        let mut out = String::new();
        for &id in self.doc.children(self.doc.root()) {
            if self.declaration.as_ref().is_some_and(|(n, _, _)| *n == id) {
                continue;
            }
            self.serialize(id, 0, XmlFormat::Compact, &BTreeMap::new(), &mut out);
        }
        out
    }
    pub fn xslt_view(&self, id: NodeId, include_owner: bool) -> Result<XsltView, Fault> {
        let root = self.doc.root();
        let mut at = id;
        let mut steps = Vec::new();
        let mut detached = None;
        while at != root {
            let Some(parent) = self.doc.parent(at) else {
                if self.fragments.contains(&at)
                    || matches!(
                        self.doc.kind(at),
                        Some(NodeKind::Attr(_) | NodeKind::Namespace { .. })
                    )
                {
                    return Err(error(
                        "Detached attribute/fragment XSLT parameters are unavailable",
                    ));
                }
                let mut xml = String::new();
                self.serialize(at, 0, XmlFormat::Compact, &BTreeMap::new(), &mut xml);
                detached = Some((at, format!("<codex-xslt-root>{xml}</codex-xslt-root>")));
                break;
            };
            let step = if matches!(self.doc.kind(at), Some(NodeKind::Attr(_))) {
                let index = self
                    .doc
                    .attribute_nodes(parent)
                    .iter()
                    .position(|&x| x == at)
                    .ok_or_else(|| error("XSLT attribute is detached"))?;
                format!("/@*[{}]", index + 1)
            } else if let Some(NodeKind::Namespace { prefix, .. }) = self.doc.kind(at) {
                format!("/namespace::*[name()='{}']", prefix)
            } else {
                let index = self
                    .doc
                    .children(parent)
                    .iter()
                    .filter(|&&x| !self.declaration.as_ref().is_some_and(|(n, _, _)| *n == x))
                    .position(|&x| x == at)
                    .ok_or_else(|| error("XSLT node is detached"))?;
                format!("/node()[{}]", index + 1)
            };
            steps.push(step);
            at = parent;
        }
        steps.reverse();
        let mut path = if detached.is_some() {
            ".".into()
        } else {
            String::new()
        };
        path.push_str(&steps.concat());
        if path.is_empty() {
            path = "/".into();
        }
        Ok(XsltView {
            owner_xml: if include_owner {
                self.xslt_xml()
            } else {
                String::new()
            },
            detached,
            path,
        })
    }
}
pub(super) fn member(n: &Node, key: &str) -> Result<Value, Fault> {
    let mut tree = n.tree.borrow_mut();
    let id = n.id;
    if matches!(key, "childNodes" | "firstChild" | "lastChild") && tree.kind(id) == 2 {
        tree.ensure_attribute_child(id).map_err(error)?;
    }
    let doc = &tree.doc;
    Ok(match key {
        "name" if !matches!(tree.kind(id), 2 | 10) => Value::Null,
        "nodeName" | "tagName" | "name" => string(tree.name(id).0),
        "baseName" => string(tree.name(id).1),
        "prefix" => string(tree.name(id).2),
        "namespaceURI" => string(tree.name(id).3),
        "nodeType" => number(tree.kind(id)),
        "nodeTypeString" => string(match tree.kind(id) {
            1 => "element",
            2 => "attribute",
            3 => "text",
            4 => "cdatasection",
            5 => "entityreference",
            6 => "entity",
            12 => "notation",
            10 => "documenttype",
            7 => "processinginstruction",
            8 => "comment",
            9 => "document",
            11 => "documentfragment",
            _ => "",
        }),
        "specified" => Value::Bool(!tree.default_attributes.contains(&id)),
        "parsed" => Value::Bool(!tree.dtd.unparsed.contains(&id)),
        "definition" => node(&n.owner, &n.tree, tree.definition(id)),
        "dataType" => datatypes::data_type(&tree, id),
        "publicId" | "systemId" | "notationName" => tree.declaration_property(id, key),
        "nodeTypedValue" if matches!(tree.kind(id), 5 | 6 | 9 | 10 | 11 | 12) => Value::Null,
        "nodeTypedValue" => datatypes::read(&tree, id)?,
        "text" => string(datatypes::display_text(&tree, id)),
        "value" if tree.kind(id) == 2 => string(tree.text(id)),
        "data" if matches!(tree.kind(id), 3 | 4 | 7 | 8) => string(tree.text(id)),
        "target" if tree.kind(id) == 7 => string(tree.name(id).0),
        "length" if matches!(tree.kind(id), 3 | 4 | 8) => {
            number(tree.text(id).encode_utf16().count())
        }
        "nodeValue" => {
            if matches!(tree.kind(id), 1 | 5 | 6 | 9 | 10 | 11 | 12) {
                Value::Null
            } else {
                string(tree.text(id))
            }
        }
        "xml" => string(tree.formatted_xml(id, tree.kind(id) == 9, XmlFormat::Automation)),
        "ownerDocument" => {
            if tree.kind(id) == 9 {
                Value::Null
            } else {
                wrap(XmlObject::DocumentView(n.owner.clone()))
            }
        }
        "parentNode" => node(
            &n.owner,
            &n.tree,
            if tree.kind(id) == 2 {
                None
            } else {
                tree.parent(id)
            },
        ),
        "firstChild" => node(&n.owner, &n.tree, tree.children(id).first().copied()),
        "lastChild" => node(&n.owner, &n.tree, tree.children(id).last().copied()),
        "previousSibling" | "nextSibling" => {
            let found = tree.parent(id).and_then(|p| {
                let c = tree.children(p);
                let i = c.iter().position(|n| *n == id)?;
                if key == "nextSibling" {
                    c.get(i + 1).copied()
                } else {
                    i.checked_sub(1).and_then(|i| c.get(i).copied())
                }
            });
            node(&n.owner, &n.tree, found)
        }
        "childNodes" => nodes(n, Selection::Children(id)),
        "attributes" => {
            if matches!(tree.kind(id), 1 | 6 | 10 | 12) {
                nodes(n, Selection::Attributes(id))
            } else {
                Value::Null
            }
        }
        "entities" | "notations" if tree.kind(id) == 10 => nodes(n, Selection::Declarations(id, if key == "entities" {6} else {12})),
        "documentElement" if tree.kind(id) == 9 => node(&n.owner, &n.tree, doc.root_element()),
        "doctype" if tree.kind(id) == 9 => node(&n.owner, &n.tree, doc.children(id).iter().copied().find(|id| tree.kind(*id)==10)),
        "url" if tree.kind(id) == 9 => string(""),
        "implementation" if tree.kind(id) == 9 => wrap(XmlObject::Implementation),
        _ => return Err(error(format!("member {key} is unavailable"))),
    })
}
pub(super) fn set(n: &Node, key: &str, value: &Value) -> Result<(), Fault> {
    if key == "dataType" {
        let text = properties::node_text(value, false)?;
        let mut tree = n.tree.borrow_mut();
        return datatypes::set_type(n, &mut tree, &text);
    }
    if !matches!(
        key,
        "text" | "nodeValue" | "value" | "data" | "nodeTypedValue"
    ) {
        return Err(error(format!("property {key} is read-only or unsupported")));
    }
    // Coerce before acquiring the tree lock and validate before detaching any
    // children. An unsuccessful typed assignment leaves the old value intact.
    let bytes = if key == "nodeTypedValue" {
        if let Value::OleArray(array) = value { Some(ole_array::bytes(array)?) } else { None }
    } else { None };
    let mut s = if bytes.is_some() { String::new() }
        else { properties::node_text(value, matches!(key, "nodeValue" | "nodeTypedValue"))? };
    let date_input = if let Value::Date(date) = value { Some(date.borrow()) } else { None };
    let mut tree = n.tree.borrow_mut();
    let id = n.id;
    if key == "nodeTypedValue" && !matches!(tree.kind(id), 1 | 2 | 3 | 4 | 7 | 8) {
        return Err(error("This node has no typed value"));
    }
    let date = if key == "nodeTypedValue" {
        let result = datatypes::write_value(&tree, id, value, s, bytes.as_deref(), date_input)?;
        s = result.0;
        result.1
    } else {
        if key == "text" { datatypes::validate_text(&tree, id, &s)?; }
        None
    };
    tree.default_attributes.remove(&id);
    tree.raw_attributes.remove(&id);
    match tree.kind(id) {
        1 if matches!(key, "text" | "nodeTypedValue") => {
            datatypes::invalidate(&mut tree, id);
            tree.space_start.remove(&id);
            for c in tree.doc.children(id).to_vec() {
                tree.doc.detach(c).map_err(error)?;
            }
            tree.doc.append_text(id, &s).map_err(error)?;
        }
        3 | 4 => {
            if tree.cdata.contains(&id) && s.contains("]]>") {
                return Err(error("Invalid CDATA content"));
            }
            datatypes::validate_child_text(&tree, id, &s)?;
            tree.doc.set_text(id, &s).map_err(error)?;
            datatypes::invalidate(&mut tree, id);
            if let Some(attr) = tree.dtd.parents.get(&id).copied().filter(|a| tree.kind(*a) == 2) {
                tree.set_attribute_value(attr, &s)?;
            }
        }
        2 => {
            datatypes::invalidate(&mut tree, id);
            tree.set_attribute_value(id, &s)?;
            tree.replace_attribute_child(id, &s)?;
        }
        7 | 8 => {
            extra::replace_character(n, &mut tree, &s)?;
        }
        _ => return Err(error("This node value cannot be assigned")),
    }
    datatypes::written(&mut tree, id);
    if let Some(date) = date { tree.date_values.insert(id, date); }
    Ok(())
}
pub(super) fn list_member(list: &Nodes, key: &str) -> Result<Value, Fault> {
    if key == "length" {
        return Ok(number(list.select(None).0));
    }
    Err(error(format!("node list member {key} is unavailable")))
}
pub(super) fn list_call(list: &mut Nodes, method: &str, values: &[Value]) -> Result<Value, Fault> {
    if matches!(
        method,
        "setNamedItem" | "removeNamedItem" | "getQualifiedItem" | "removeQualifiedItem"
    ) {
        return extra::map_call(list, method, values);
    }
    let selected = match (method, values) {
        ("item", [i]) => {
            let i = i.number()?;
            let (len, node) = list.select(if i >= 0. && i.fract() == 0. {
                Some(i as usize)
            } else {
                None
            });
            list.cursor = if node.is_some() { i as usize } else { len };
            node
        }
        ("nextNode", []) => {
            let (_, node) = list.select(Some(list.cursor));
            if node.is_some() {
                list.cursor += 1;
            }
            node
        }
        ("reset", []) => {
            list.cursor = 0;
            return Ok(Value::Null);
        }
        ("getNamedItem", [name]) => {
            let name = name.text();
            let mut found = None;
            for i in 0..list.select(None).0 {
                if let Some(n) = list.select(Some(i)).1 {
                    let loc = n.borrow().clone();
                    if loc.tree.borrow().name(loc.id).0 == name {
                        found = Some(n);
                        break;
                    }
                }
            }
            found
        }
        _ => return Err(error(format!("node list {method}: unsupported arguments"))),
    };
    Ok(selected
        .map(|n| wrap(XmlObject::Node(n)))
        .unwrap_or(Value::Null))
}
impl Nodes {
    fn select(&self, index: Option<usize>) -> (usize, Option<NodeHandle>) {
        match &self.selection {
            Collection::Fixed(nodes) => (nodes.len(), index.and_then(|i| nodes.get(i).cloned())),
            Collection::Declarations(parent, kind) => {
                let n = parent.borrow().clone();
                let tree = n.tree.borrow();
                let ids = tree.ids(&Selection::Declarations(n.id, *kind));
                (ids.len(), index.and_then(|i| ids.get(i)).map(|id| anchor(&n.owner, &n.tree, *id)))
            }
            Collection::Children(parent) | Collection::Attributes(parent) => {
                let n = parent.borrow().clone();
                let tree = n.tree.borrow();
                if matches!(&self.selection, Collection::Children(_)) {
                    let ids = tree.children(n.id);
                    (
                        ids.len(),
                        index
                            .and_then(|i| ids.get(i))
                            .map(|id| anchor(&n.owner, &n.tree, *id)),
                    )
                } else {
                    let ids = tree.ids(&Selection::Attributes(n.id));
                    (
                        ids.len(),
                        index
                            .and_then(|i| ids.get(i))
                            .map(|id| anchor(&n.owner, &n.tree, *id)),
                    )
                }
            }
        }
    }
}
pub(super) fn is_method(key: &str) -> bool {
    extra::is_method(key)
        || matches!(
            key,
            "selectNodes"
                | "selectSingleNode"
                | "createElement"
                | "createTextNode"
                | "createComment"
                | "createCDATASection"
                | "appendChild"
                | "insertBefore"
                | "replaceChild"
                | "removeChild"
                | "getAttribute"
                | "setAttribute"
                | "removeAttribute"
                | "cloneNode"
                | "hasChildNodes"
                | "item"
                | "nextNode"
                | "reset"
                | "getNamedItem"
        )
}
pub(super) fn call(n: &Node, method: &str, values: &[Value]) -> Result<Value, Fault> {
    if extra::is_method(method) {
        return extra::call(n, method, values);
    }
    if method == "cloneNode" && n.tree.borrow().kind(n.id) == 9 {
        return extra::clone_document(n, values);
    }
    if matches!(method, "selectNodes" | "selectSingleNode") {
        let [expression] = values else {
            return Err(error("XPath expression expected"));
        };
        let namespaces = match &*n.owner.borrow() {
            XmlObject::Document(d) => d.namespace_bindings.clone(),
            _ => Vec::new(),
        };
        let bindings: Vec<_> = namespaces.iter().map(|(prefix, uri)| (prefix.as_str(), uri.as_str())).collect();
        let xp =
            oxml::XPath::compile_with_namespaces(&expression.text(), &bindings).map_err(error)?;
        let ids = {
            let tree = n.tree.borrow();
            let expanded = if tree.special.is_empty() { None } else { Some(tree.expanded()) };
            let doc = expanded.as_ref().map(|t|&t.doc).unwrap_or(&tree.doc);
            xp.evaluate_from_with(doc, n.id, &oxml::xpath::EvalContext::new())
                .map_err(error)?
                .nodes()
                .ok_or_else(|| error("XPath must return a node-set"))?
                .to_vec()
        };
        return Ok(if method == "selectSingleNode" {
            node(&n.owner, &n.tree, ids.first().copied())
        } else {
            nodes(n, Selection::Fixed(ids))
        });
    }
    // Resolve external handles before locking this tree (including self aliases).
    let other = values.first().and_then(|v| {
        if let Value::Xml(h) = v {
            context(h)
        } else {
            None
        }
    });
    let reference = values.get(1).and_then(|v| {
        if let Value::Xml(h) = v {
            context(h)
        } else {
            None
        }
    });
    if matches!(method, "appendChild" | "insertBefore" | "replaceChild")
        && other
            .as_ref()
            .is_some_and(|n| n.tree.borrow().kind(n.id) == 11)
    {
        return extra::insert_fragment(
            n,
            other.as_ref().unwrap(),
            reference.as_ref(),
            method,
            values,
        );
    }
    if matches!(method, "appendChild" | "insertBefore" | "replaceChild") {
        if let Some(other) = &other {
            if !Arc::ptr_eq(&n.tree, &other.tree) {
                return transfer(n, other, reference.as_ref(), method, values);
            }
        }
    }
    let mut tree = n.tree.borrow_mut();
    let id = n.id;
    let result = match (method, values) {
        ("hasChildNodes", []) => return Ok(Value::Bool(!tree.children(id).is_empty())),
        ("getAttribute", [name]) => {
            return Ok(tree
                .attr(id, &name.text())
                .map(|a| string(tree.text(a)))
                .unwrap_or(Value::Null))
        }
        ("setAttribute", [name, value]) => {
            let name = name.text();
            extra::set_attribute(&mut tree, id, &name, &value.text())?;
            return Ok(Value::Null);
        }
        ("removeAttribute", [name]) => {
            if let Some(attr) = tree.attr(id, &name.text()) {
                extra::detach_attribute(n, &mut tree, attr)?;
            }
            return Ok(Value::Null);
        }
        ("createElement" | "createTextNode" | "createComment" | "createCDATASection", [value]) => {
            if tree.kind(id) != 9 {
                return Err(error("Node creation requires a document"));
            }
            let text = value.text();
            let parent = tree.scratch()?;
            let c = match method {
                "createElement" => tree.doc.append_element(parent, None, &text),
                "createComment" => tree.doc.append_comment(parent, &text),
                _ => {
                    if method == "createCDATASection" && text.contains("]]>") {
                        return Err(error("Invalid CDATA content"));
                    }
                    tree.doc.append_text(parent, &text)
                }
            }
            .map_err(error)?;
            tree.doc.detach(c).map_err(error)?;
            if method == "createCDATASection" {
                tree.cdata.insert(c);
            }
            c
        }
        ("appendChild", [_])
        | ("removeChild", [_])
        | ("insertBefore", [_, _])
        | ("replaceChild", [_, _]) => {
            let other = other.ok_or_else(|| error("XML node expected"))?;
            if !Arc::ptr_eq(&n.tree, &other.tree) {
                return Err(error("Not a child of this node"));
            }
            let c = other.id;
            if method == "removeChild" {
                if tree.doc.parent(c) != Some(id) {
                    return Err(error("Not a child of this node"));
                }
                tree.doc.detach(c).map_err(error)?;
                datatypes::invalidate(&mut tree, id);
                c
            } else if method == "appendChild"
                || (method == "insertBefore" && matches!(values.get(1), Some(Value::Null)))
            {
                let old_parent = tree.doc.parent(c);
                tree.doc.reparent(c, id).map_err(error)?;
                if let Some(parent) = old_parent { datatypes::invalidate(&mut tree, parent); }
                datatypes::invalidate(&mut tree, id);
                c
            } else {
                let r = reference.ok_or_else(|| error("Reference node expected"))?;
                if !Arc::ptr_eq(&n.tree, &r.tree) || tree.doc.parent(r.id) != Some(id) {
                    return Err(error("Reference is not a child"));
                }
                if r.id == c {
                    return Ok(node(&n.owner, &n.tree, Some(c)));
                }
                let children = tree.doc.children(id);
                let mut pos = children.iter().position(|x| *x == r.id).unwrap();
                if children
                    .iter()
                    .position(|x| *x == c)
                    .is_some_and(|i| i < pos)
                {
                    pos -= 1;
                }
                let root_replace = method == "replaceChild"
                    && tree.kind(id) == 9
                    && tree.kind(c) == 1
                    && tree.doc.root_element() == Some(r.id);
                let old_parent = tree.doc.parent(c);
                if root_replace {
                    tree.doc.detach(r.id).map_err(error)?;
                }
                if let Err(e) = tree.doc.insert_at(id, pos, c) {
                    if root_replace {
                        tree.doc.insert_at(id, pos, r.id).map_err(error)?;
                    }
                    return Err(error(e));
                }
                if let Some(parent) = old_parent { datatypes::invalidate(&mut tree, parent); }
                if method == "replaceChild" {
                    tree.doc.detach(r.id).map_err(error)?;
                    datatypes::invalidate(&mut tree, id);
                    r.id
                } else {
                    datatypes::invalidate(&mut tree, id);
                    c
                }
            }
        }
        ("cloneNode", [deep]) => {
            let attribute = tree.kind(id) == 2;
            let parent = if attribute { tree.dtd_attribute_holder().map_err(error)? } else { tree.scratch()? };
            let c = copy_node(&mut tree, id, parent, deep.truth())?;
            if attribute {
                tree.detached_attributes.insert(c);
                if !deep.truth() { tree.dtd.children.insert(c, Vec::new()); }
            } else { tree.doc.detach(c).map_err(error)?; }
            if matches!(tree.kind(c), 6 | 10 | 12) {
                let mut names = n.tree.interfaces.borrow_mut();
                for (id, (kind, _, _)) in &tree.special {
                    if let Some(name) = declarations::type_name(*kind) { names.insert(*id, name); }
                }
            }
            c
        }
        _ => return Err(error(format!("DOM {method}: unsupported arguments"))),
    };
    Ok(node(&n.owner, &n.tree, Some(result)))
}

// An owned description also supports cloneNode within one arena. Keeping the
// old IDs lets transfer redirect every interface, including attributes and
// fixed XPath results, without retaining the entire source document.
struct CopyPlan {
    old: NodeId,
    kind: usize,
    name: (String, String, String, String),
    text: String,
    attributes: Vec<CopyPlan>,
    namespaces: Vec<(NodeId, String, String)>,
    children: Vec<CopyPlan>,
    attribute_order: Vec<NodeId>,
    special: Option<(usize, String, String)>,
    default: bool,
    default_value: Option<String>,
    raw_attribute: Option<(String, String)>,
    explicit_empty: bool,
    space_after: bool,
    space_start: bool,
    date_value: Option<(String, crate::ks::date::Date)>,
    untyped_value: Option<String>,
    schema_type: Option<String>,
}
impl CopyPlan {
    fn capture(tree: &Tree, id: NodeId, deep: bool) -> Result<Self, Fault> {
        stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            crate::execution::check()?;
            let kind = tree.kind(id);
            if !matches!(kind, 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 10 | 11 | 12) {
                return Err(error("This node type cannot be copied"));
            }
            Ok(Self {
                special: tree.special.get(&id).cloned(),
                default: tree.default_attributes.contains(&id),
                default_value: tree.default_values.get(&id).cloned(),
                raw_attribute: tree.raw_attributes.get(&id).cloned(),
                explicit_empty: tree.explicit_empty.contains(&id),
                space_after: tree.space_after.contains(&id),
                space_start: deep && tree.space_start.contains(&id),
                date_value: if deep { tree.date_values.get(&id).cloned() } else { None },
                untyped_value: tree.untyped_values.get(&id).cloned(),
                schema_type: tree.schema_types.get(&id).cloned(),
                attribute_order: tree.ids(&Selection::Attributes(id)),
                old: id,
                kind,
                name: tree.name(id),
                text: if matches!(kind, 1 | 11) {
                    String::new()
                } else {
                    tree.text(id)
                },
                attributes: tree
                    .ids(&Selection::Attributes(id))
                    .iter()
                    // Namespace nodes have DOM type 2 too, but are copied
                    // through `namespaces` rather than as ordinary attributes.
                    .filter(|a| matches!(tree.doc.kind(**a), Some(NodeKind::Attr(_))))
                    .map(|a| Self::capture(tree, *a, false))
                    .collect::<Result<_, _>>()?,
                namespaces: tree
                    .doc
                    .namespace_nodes(id)
                    .iter()
                    .filter_map(|a| match tree.doc.kind(*a) {
                        Some(NodeKind::Namespace { prefix, uri }) if prefix != "xml" => {
                            Some((*a, prefix.to_owned(), uri.to_owned()))
                        }
                        _ => None,
                    })
                    .collect(),
                children: if deep || kind == 5 || kind == 2 {
                    tree.children(id)
                        .iter()
                        .map(|c| Self::capture(tree, *c, true))
                        .collect::<Result<_, _>>()?
                } else {
                    Vec::new()
                },
            })
        })
    }
    fn build(
        &self,
        tree: &mut Tree,
        parent: NodeId,
        mapping: &mut Vec<(NodeId, NodeId)>,
    ) -> Result<NodeId, Fault> {
        stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            crate::execution::check()?;
            let ns = if self.name.3.is_empty() {
                None
            } else {
                Some(self.name.3.as_str())
            };
            let virtual_parent = matches!(tree.kind(parent), 2 | 10);
            let backing_parent = if virtual_parent { tree.scratch()? } else { parent };
            let id = match self.kind {
                1 => tree.doc.append_element(backing_parent, ns, &self.name.1),
                11 => tree.doc.append_element(backing_parent, None, "fragment"),
                5 | 6 | 12 => tree.doc.append_element(backing_parent, None, "dtd-node"),
                10 => tree.doc.append_pi(backing_parent, "codex-doctype", ""),
                2 => {
                    let parent = if virtual_parent { tree.dtd_attribute_holder().map_err(error)? } else { parent };
                    tree.doc
                        .set_attribute(parent, ns, &self.name.1, &self.text)
                        .map_err(error)?;
                    Ok(*tree
                        .doc
                        .attribute_nodes(parent)
                        .last()
                        .ok_or_else(|| error("Attribute was not created"))?)
                }
                3 | 4 => tree.doc.append_text(backing_parent, &self.text),
                7 => tree.doc.append_pi(backing_parent, &self.name.0, &self.text),
                8 => tree.doc.append_comment(backing_parent, &self.text),
                _ => return Err(error("This node type cannot be copied")),
            }
            .map_err(error)?;
            if virtual_parent { tree.dtd_attach(parent, id, self.kind == 2).map_err(error)?; }
            mapping.push((self.old, id));
            if let Some(special) = &self.special { tree.special.insert(id, special.clone()); }
            if self.default { tree.default_attributes.insert(id); }
            if let Some(value) = &self.default_value { tree.default_values.insert(id, value.clone()); }
            if let Some(raw) = &self.raw_attribute { tree.raw_attributes.insert(id, raw.clone()); }
            if self.explicit_empty { tree.explicit_empty.insert(id); }
            if self.space_after { tree.space_after.insert(id); }
            if self.space_start { tree.space_start.insert(id); }
            if self.kind == 11 {
                tree.fragments.insert(id);
            }
            if self.kind == 4 {
                tree.cdata.insert(id);
            }
            if matches!(self.kind, 1 | 2) {
                tree.names.insert(id, self.name.clone());
            }
            for (old, prefix, uri) in &self.namespaces {
                let prefix = if prefix.is_empty() {
                    None
                } else {
                    Some(prefix.as_str())
                };
                let new = tree.doc.declare_namespace(id, prefix, uri).map_err(error)?;
                mapping.push((*old, new));
            }
            for a in &self.attributes {
                a.build(tree, id, mapping)?;
            }
            if !self.attribute_order.is_empty() {
                tree.attribute_order.insert(
                    id,
                    self.attribute_order
                        .iter()
                        .filter_map(|old| {
                            mapping.iter().find(|(a, _)| a == old).map(|(_, new)| *new)
                        })
                        .collect(),
                );
            }
            for c in &self.children {
                c.build(tree, id, mapping)?;
            }
            if let Some(date) = &self.date_value { tree.date_values.insert(id, date.clone()); }
            if let Some(name) = &self.untyped_value { tree.untyped_values.insert(id, name.clone()); }
            if let Some(name) = &self.schema_type { tree.schema_types.insert(id,name.clone()); }
            if matches!(self.kind, 6 | 12) { tree.refresh_declaration(id); }
            Ok(id)
        })
    }
}

fn clear_metadata(tree: &mut Tree, ids: impl Iterator<Item = NodeId>) {
    for id in ids {
        tree.special.remove(&id);
        tree.dtd.remove(id);
        tree.default_attributes.remove(&id);
        tree.default_values.remove(&id);
        tree.raw_attributes.remove(&id);
        tree.names.remove(&id);
        tree.cdata.remove(&id);
        tree.explicit_empty.remove(&id);
        tree.space_after.remove(&id);
        tree.space_start.remove(&id);
        tree.date_values.remove(&id);
        tree.untyped_values.remove(&id);
        tree.schema_types.remove(&id);
        tree.fragments.remove(&id);
        tree.detached_attributes.remove(&id);
        tree.attribute_order.remove(&id);
    }
}

fn copy_node(tree: &mut Tree, id: NodeId, parent: NodeId, deep: bool) -> Result<NodeId, Fault> {
    let mut plan = CopyPlan::capture(tree, id, deep)?;
    if plan.kind == 2 && !deep {
        plan.text.clear();
        plan.children.clear();
        plan.raw_attribute = None;
    }
    let mut mapping = Vec::new();
    let result = plan.build(tree, parent, &mut mapping);
    if result.is_err() {
        if let Some((_, root)) = mapping.first() {
            let _ = tree.doc.remove(*root);
        }
        clear_metadata(tree, mapping.into_iter().map(|(_, new)| new));
    }
    result
}

// Called only with MOVEMENT's exclusive guard. Validate and build off-tree
// first; the final attach/remove/rebind sequence has no cancellation point.
// A failed insertion must leave both documents and all old references intact.
fn transfer(
    target: &Node,
    source: &Node,
    reference: Option<&Node>,
    method: &str,
    values: &[Value],
) -> Result<Value, Fault> {
    if !matches!(
        (method, values),
        ("appendChild", [_]) | ("insertBefore" | "replaceChild", [_, _])
    ) {
        return Err(error("Invalid transfer arguments"));
    }
    let mut src = source.tree.borrow_mut();
    let mut dst = target.tree.borrow_mut();
    if src.legacy_datatypes != dst.legacy_datatypes { return Err(error("Nodes belong to different MSXML generations")); }
    let kind = src.kind(source.id);
    let parent_kind = dst.kind(target.id);
    if !matches!(kind, 1 | 3 | 4 | 7 | 8) || !matches!(parent_kind, 1 | 9) {
        return Err(error("This node cannot be inserted here"));
    }
    let reference = if method == "appendChild"
        || (method == "insertBefore" && matches!(values.get(1), Some(Value::Null)))
    {
        None
    } else {
        let r = reference.ok_or_else(|| error("Reference node expected"))?;
        if !Arc::ptr_eq(&target.tree, &r.tree) || dst.doc.parent(r.id) != Some(target.id) {
            return Err(error("Reference is not a child"));
        }
        Some(r.id)
    };
    let replaced = reference.filter(|_| method == "replaceChild");
    if parent_kind == 9 {
        if kind == 1
            && dst
                .doc
                .root_element()
                .is_some_and(|root| Some(root) != replaced)
        {
            return Err(error("A document can have only one root element"));
        }
        if kind == 4
            || (kind == 3
                && src
                    .text(source.id)
                    .chars()
                    .any(|c| !matches!(c, ' ' | '\t' | '\n')))
        {
            return Err(error(
                "Character data cannot be inserted at the document root",
            ));
        }
    }
    let position = reference
        .and_then(|r| dst.doc.children(target.id).iter().position(|id| *id == r))
        .unwrap_or(dst.doc.children(target.id).len());
    let plan = CopyPlan::capture(&src, source.id, true)?;
    let scratch = dst.scratch()?;
    let staging = dst
        .doc
        .append_element(scratch, None, "transfer")
        .map_err(error)?;
    let mut mapping = Vec::new();
    let built = plan.build(&mut dst, staging, &mut mapping).and_then(|id| {
        crate::execution::check()?;
        Ok(id)
    });
    let new = match built {
        Ok(id) => id,
        Err(e) => {
            let _ = dst.doc.remove(staging);
            clear_metadata(&mut dst, mapping.into_iter().map(|(_, id)| id));
            return Err(e);
        }
    };
    if let Some(old) = replaced {
        dst.doc.detach(old).map_err(error)?;
    }
    if let Err(e) = dst.doc.insert_at(target.id, position, new) {
        if let Some(old) = replaced {
            dst.doc.insert_at(target.id, position, old).map_err(error)?;
        }
        let _ = dst.doc.remove(staging);
        clear_metadata(&mut dst, mapping.into_iter().map(|(_, id)| id));
        return Err(error(e));
    }
    datatypes::invalidate(&mut dst, target.id);
    if let Some(parent) = src.doc.parent(source.id) { datatypes::invalidate(&mut src, parent); }
    // Source has already been checked to be a live removable child kind.
    src.doc.remove(source.id).map_err(error)?;
    clear_metadata(&mut src, mapping.iter().map(|(id, _)| *id));
    let _ = dst.doc.remove(staging);
    let mut old_views = source.tree.views.borrow_mut();
    let mut new_views = target.tree.views.borrow_mut();
    for (old, new) in mapping {
        if let Some(views) = old_views.remove(&old) {
            let dest = new_views.entry(new).or_default();
            dest.retain(|v| v.strong_count() != 0);
            for weak in views {
                if let Some(view) = weak.upgrade() {
                    *view.borrow_mut() = Node {
                        owner: target.owner.clone(),
                        tree: target.tree.clone(),
                        id: new,
                    };
                    dest.push(weak);
                }
            }
        }
    }
    drop(new_views);
    drop(old_views);
    Ok(node(
        &target.owner,
        &target.tree,
        Some(replaced.unwrap_or(new)),
    ))
}
