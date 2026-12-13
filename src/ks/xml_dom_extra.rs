//! Additional DOM operations. Identity-changing operations run under MOVEMENT.
use super::*;

pub(super) fn exclusive(method: &str) -> bool {
    matches!(
        method,
        "removeAttribute"
            | "removeAttributeNode"
            | "setAttributeNode"
            | "setNamedItem"
            | "removeNamedItem"
            | "removeQualifiedItem"
            | "appendData"
            | "insertData"
            | "deleteData"
            | "replaceData"
            | "_setRoot"
    )
}
pub(super) fn set_attribute(
    tree: &mut Tree,
    parent: NodeId,
    name: &str,
    value: &str,
) -> Result<(), Fault> {
    let expanded = if let Some(id) = tree.attr(parent, name) {
        tree.name(id)
    } else {
        qname(name, "")?
    };
    put_attribute(tree, parent, &expanded, value)?;
    if let Some(id)=tree.attr(parent,name){tree.default_attributes.remove(&id);tree.raw_attributes.remove(&id);}
    Ok(())
}
pub(super) fn is_method(method: &str) -> bool {
    matches!(
        method,
        "createElement"
            | "createNode"
            | "createAttribute"
            | "createProcessingInstruction"
            | "createDocumentFragment"
            | "getAttributeNode"
            | "setAttributeNode"
            | "removeAttributeNode"
            | "setNamedItem"
            | "removeNamedItem"
            | "getQualifiedItem"
            | "removeQualifiedItem"
            | "appendData"
            | "substringData"
            | "insertData"
            | "deleteData"
            | "replaceData"
            | "splitText"
            | "normalize"
            | "getElementsByTagName"
    )
}

// Rebinding within the same arena must not lock the registry twice.
fn rebind(source: &Node, target: &Node, mapping: &[(NodeId, NodeId)]) {
    let mut moved = Vec::new();
    {
        let mut views = source.tree.views.borrow_mut();
        for (old, new) in mapping {
            if let Some(entries) = views.remove(old) {
                moved.push((*new, entries));
            }
        }
    }
    let mut views = target.tree.views.borrow_mut();
    for (id, entries) in moved {
        let dest = views.entry(id).or_default();
        dest.retain(|v| v.strong_count() != 0);
        for weak in entries {
            if let Some(handle) = weak.upgrade() {
                *handle.borrow_mut() = Node {
                    owner: target.owner.clone(),
                    tree: target.tree.clone(),
                    id,
                };
                dest.push(weak);
            }
        }
    }
}

fn qname(name: &str, uri: &str) -> Result<(String, String, String, String), Fault> {
    let pieces: Vec<_> = name.split(':').collect();
    if pieces.len() > 2 || pieces.iter().any(|p| p.is_empty()) {
        return Err(error("Invalid qualified name"));
    }
    for part in &pieces {
        super::super::parse(&format!("<{part}/>")).map_err(error)?;
    }
    let local = pieces.last().unwrap().to_string();
    let prefix = if pieces.len() == 2 { pieces[0] } else { "" }.to_string();
    Ok((name.into(), local, prefix, uri.into()))
}
pub(super) fn put_attribute(
    tree: &mut Tree,
    parent: NodeId,
    name: &(String, String, String, String),
    value: &str,
) -> Result<NodeId, Fault> {
    let mut order = tree.ids(&Selection::Attributes(parent));
    if name.0 == "xmlns" || name.2 == "xmlns" || name.3 == "http://www.w3.org/2000/xmlns/" {
        let id = tree
            .doc
            .declare_namespace(
                parent,
                if name.0 == "xmlns" {
                    None
                } else {
                    Some(&name.1)
                },
                value,
            )
            .map_err(error)?;
        if !order.contains(&id) {
            order.push(id);
        }
        tree.attribute_order.insert(parent, order);
        return Ok(id);
    }
    let ns = if name.3.is_empty() {
        None
    } else {
        Some(name.3.as_str())
    };
    tree.doc
        .set_attribute(parent, ns, &name.1, value)
        .map_err(error)?;
    let id = tree
        .doc
        .attribute_nodes(parent)
        .iter()
        .copied()
        .find(|a| {
            let Some(NodeKind::Attr(a)) = tree.doc.kind(*a) else {
                return false;
            };
            tree.doc.name(a.name).is_some_and(|n| {
                n.local == name.1 && n.namespace.as_deref().unwrap_or("") == name.3
            })
        })
        .ok_or_else(|| error("Attribute was not created"))?;
    tree.names.insert(id, name.clone());
    datatypes::invalidate(tree, id);
    tree.replace_attribute_child(id, value)?;
    tree.default_attributes.remove(&id);
    tree.raw_attributes.remove(&id);
    if !order.contains(&id) {
        order.push(id);
    }
    tree.attribute_order.insert(parent, order);
    Ok(id)
}
fn detached_attribute(
    tree: &mut Tree,
    name: &(String, String, String, String),
    value: &str,
) -> Result<NodeId, Fault> {
    let scratch = tree.scratch()?;
    let carrier = tree
        .doc
        .append_element(scratch, None, "attribute")
        .map_err(error)?;
    match put_attribute(tree, carrier, name, value) {
        Ok(id) => {
            tree.detached_attributes.insert(id);
            Ok(id)
        }
        Err(e) => {
            let _ = tree.doc.remove(carrier);
            Err(e)
        }
    }
}
pub(super) fn detach_attribute(n: &Node, tree: &mut Tree, id: NodeId) -> Result<NodeId, Fault> {
    let default = tree.default_values.get(&id).cloned();
    let parent = tree.doc.parent(id);
    let name = tree.name(id);
    let new = detached_attribute(tree, &tree.name(id), &tree.text(id))?;
    datatypes::invalidate(tree, id);
    if let Some(children) = tree.dtd.children.remove(&id) {
        for child in &children { tree.dtd.parents.insert(*child, new); }
        tree.dtd.children.insert(new, children);
    }
    rebind(n, n, &[(id, new)]);
    tree.doc.remove(id).map_err(error)?;
    clear_metadata(tree, std::iter::once(id));
    if let (Some(parent), Some(value)) = (parent, default) {
        let replacement = put_attribute(tree, parent, &name, &value)?;
        tree.default_attributes.insert(replacement);
        tree.default_values.insert(replacement, value);
    }
    Ok(new)
}
fn attribute_node(target: &Node, source: &Node) -> Result<Value, Fault> {
    let (name, value, children) = {
        let src = source.tree.borrow();
        if src.kind(source.id) != 2 {
            return Err(error("Attribute node expected"));
        }
        if !src.detached_attributes.contains(&source.id) {
            if Arc::ptr_eq(&target.tree, &source.tree)
                && src.doc.parent(source.id) == Some(target.id)
            {
                return Ok(node(&target.owner, &target.tree, Some(source.id)));
            }
            return Err(error(
                "Remove the attribute from its owner before assigning it",
            ));
        }
        (src.name(source.id), src.text(source.id), src.children(source.id).iter()
            .map(|child| CopyPlan::capture(&src, *child, true)).collect::<Result<Vec<_>, _>>()?)
    };
    let (new, old) = {
        let mut dst = target.tree.borrow_mut();
        if dst.kind(target.id) != 1 {
            return Err(error("Element expected"));
        }
        let previous = dst
            .ids(&Selection::Attributes(target.id))
            .into_iter()
            .find(|id| {
                let other = dst.name(*id);
                other.1 == name.1 && other.3 == name.3
            });
        let old = previous
            .map(|id| detach_attribute(target, &mut dst, id))
            .transpose()?;
        let new = put_attribute(&mut dst, target.id, &name, &value)?;
        (new, old)
    };
    let mut mapping = vec![(source.id, new)];
    {
        let mut dst = target.tree.borrow_mut();
        for child in children { child.build(&mut dst, new, &mut mapping)?; }
    }
    rebind(source, target, &mapping);
    {
        let mut src = source.tree.borrow_mut();
        src.doc.remove(source.id).map_err(error)?;
        clear_metadata(&mut src, mapping.into_iter().map(|(old, _)| old));
    }
    Ok(node(&target.owner, &target.tree, old))
}

pub(super) fn map_call(list: &mut Nodes, method: &str, values: &[Value]) -> Result<Value, Fault> {
    if let Collection::Declarations(parent, kind) = &list.selection {
        let n = parent.borrow().clone();
        let tree = n.tree.borrow();
        return match (method, values) {
            ("getQualifiedItem", [local, uri]) => {
                let found = if uri.text().is_empty() {
                    tree.ids(&Selection::Declarations(n.id, *kind)).into_iter().find(|id| tree.name(*id).0 == local.text())
                } else { None };
                Ok(node(&n.owner, &n.tree, found))
            }
            _ => Err(error("DTD declarations are read-only")),
        };
    }
    let Collection::Attributes(parent) = &list.selection else {
        return Err(error("Named attribute map expected"));
    };
    let n = parent.borrow().clone();
    match (method, values) {
        ("setNamedItem", [Value::Xml(a)]) => {
            let source = context(a).ok_or_else(|| error("Attribute node expected"))?;
            attribute_node(&n, &source)?;
            let current = context(a).ok_or_else(|| error("Attribute unavailable"))?;
            Ok(node(&current.owner, &current.tree, Some(current.id)))
        }
        ("removeNamedItem", [name]) => {
            let mut tree = n.tree.borrow_mut();
            let id = tree.attr(n.id, &name.text());
            let removed = id
                .map(|id| detach_attribute(&n, &mut tree, id))
                .transpose()?;
            Ok(node(&n.owner, &n.tree, removed))
        }
        ("getQualifiedItem" | "removeQualifiedItem", [local, uri]) => {
            let mut tree = n.tree.borrow_mut();
            let (local, uri) = (local.text(), uri.text());
            let id = tree
                .ids(&Selection::Attributes(n.id))
                .into_iter()
                .find(|id| {
                    let name = tree.name(*id);
                    name.1 == local && name.3 == uri
                });
            let id = if method == "removeQualifiedItem" {
                id.map(|id| detach_attribute(&n, &mut tree, id))
                    .transpose()?
            } else {
                id
            };
            Ok(node(&n.owner, &n.tree, id))
        }
        _ => Err(error("Invalid named map arguments")),
    }
}

pub(super) fn replace_character(n: &Node, tree: &mut Tree, text: &str) -> Result<(), Fault> {
    let name = tree.name(n.id);
    let kind = tree.kind(n.id);
    let scratch = tree.scratch()?;
    let new = if kind == 7 {
        tree.doc.append_pi(scratch, &name.0, text)
    } else {
        tree.doc.append_comment(scratch, text)
    }
    .map_err(error)?;
    if let Some(parent) = tree.doc.parent(n.id) {
        let at = tree
            .doc
            .children(parent)
            .iter()
            .position(|id| *id == n.id)
            .ok_or_else(|| error("Character node is not a child"))?;
        tree.doc.insert_at(parent, at, new).map_err(error)?;
    } else {
        tree.doc.detach(new).map_err(error)?;
    }
    rebind(n, n, &[(n.id, new)]);
    tree.doc.remove(n.id).map_err(error)?;
    clear_metadata(tree, std::iter::once(n.id));
    Ok(())
}

fn new_node(n: &Node, kind: usize, name: &str, uri: &str, value: &str) -> Result<Value, Fault> {
    let mut tree = n.tree.borrow_mut();
    if tree.kind(n.id) != 9 {
        return Err(error("Node creation requires a document"));
    }
    if !matches!(kind, 1 | 2 | 3 | 4 | 7 | 8 | 11) {
        return Err(error("Unsupported node type"));
    }
    let parent = tree.scratch()?;
    let id = match kind {
        1 => {
            let name = qname(name, uri)?;
            let id = tree
                .doc
                .append_element(
                    parent,
                    if uri.is_empty() { None } else { Some(uri) },
                    &name.1,
                )
                .map_err(error)?;
            tree.names.insert(id, name);
            id
        }
        2 => {
            let name = qname(name, uri)?;
            return Ok(node(
                &n.owner,
                &n.tree,
                Some(detached_attribute(&mut tree, &name, value)?),
            ));
        }
        3 | 4 => {
            let id = tree.doc.append_text(parent, value).map_err(error)?;
            if kind == 4 {
                tree.cdata.insert(id);
            }
            id
        }
        7 => tree.doc.append_pi(parent, name, value).map_err(error)?,
        8 => tree.doc.append_comment(parent, value).map_err(error)?,
        11 => {
            let id = tree
                .doc
                .append_element(parent, None, "fragment")
                .map_err(error)?;
            tree.fragments.insert(id);
            id
        }
        _ => unreachable!(),
    };
    tree.doc.detach(id).map_err(error)?;
    Ok(node(&n.owner, &n.tree, Some(id)))
}

fn offset(v: &Value, len: usize) -> Result<usize, Fault> {
    let n = v.number()?;
    if !n.is_finite() || n < 0. || n.trunc() > len as f64 {
        return Err(error("Character offset is outside the node"));
    }
    Ok(n.trunc() as usize)
}
fn count(v: &Value) -> Result<usize, Fault> {
    let n = v.number()?;
    if !n.is_finite() || n < 0. {
        return Err(error("Invalid character count"));
    }
    Ok(n.trunc() as usize)
}
fn decode(chars: &[u16]) -> Result<String, Fault> {
    String::from_utf16(chars).map_err(error)
}
fn character(n: &Node, method: &str, values: &[Value]) -> Result<Value, Fault> {
    let (kind, text) = {
        let t = n.tree.borrow();
        (t.kind(n.id), t.text(n.id))
    };
    if !matches!(kind, 3 | 4 | 8) {
        return Err(error("Character data node expected"));
    }
    let mut chars: Vec<_> = text.encode_utf16().collect();
    let len = chars.len();
    match (method, values) {
        ("substringData", [a, b]) => {
            let a = offset(a, len)?;
            let end = a.saturating_add(count(b)?).min(len);
            return Ok(string(decode(&chars[a..end])?));
        }
        ("appendData", [s]) => chars.extend(s.text().encode_utf16()),
        ("insertData", [a, s]) => {
            let a = offset(a, len)?;
            chars.splice(a..a, s.text().encode_utf16());
        }
        ("deleteData", [a, b]) => {
            let a = offset(a, len)?;
            let end = a.saturating_add(count(b)?).min(len);
            chars.drain(a..end);
        }
        ("replaceData", [a, b, s]) => {
            let a = offset(a, len)?;
            let end = a.saturating_add(count(b)?).min(len);
            chars.splice(a..end, s.text().encode_utf16());
        }
        ("splitText", [at]) if kind == 3 || kind == 4 => {
            let at = offset(at, len)?;
            let before = decode(&chars[..at])?;
            let after = decode(&chars[at..])?;
            let mut t = n.tree.borrow_mut();
            let scratch = t.scratch()?;
            let new = t.doc.append_text(scratch, &after).map_err(error)?;
            if kind == 4 {
                t.cdata.insert(new);
            }
            if let Some(parent) = t.doc.parent(n.id) {
                let pos = t
                    .doc
                    .children(parent)
                    .iter()
                    .position(|id| *id == n.id)
                    .unwrap();
                t.doc.insert_at(parent, pos + 1, new).map_err(error)?;
            } else {
                t.doc.detach(new).map_err(error)?;
            }
            t.doc.set_text(n.id, &before).map_err(error)?;
            datatypes::invalidate(&mut t, n.id);
            return Ok(node(&n.owner, &n.tree, Some(new)));
        }
        _ => return Err(error("Invalid character data arguments")),
    }
    let updated = decode(&chars)?;
    if updated != text { set(n, "nodeValue", &string(updated))?; }
    Ok(Value::Null)
}

fn normalize(tree: &mut Tree, id: NodeId) -> Result<(), Fault> {
    stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
        let children = tree.doc.children(id).to_vec();
        let mut group = Vec::new();
        for child in children.into_iter().map(Some).chain(std::iter::once(None)) {
            if child.is_some_and(|c| tree.kind(c) == 3) {
                group.push(child.unwrap());
                continue;
            }
            if !group.is_empty() {
                let text = group.iter().map(|c| tree.text(*c)).collect::<String>();
                if group.len() > 1 || text.is_empty() {
                    datatypes::invalidate(tree, id);
                    let at = tree
                        .doc
                        .children(id)
                        .iter()
                        .position(|c| *c == group[0])
                        .unwrap();
                    for old in &group {
                        tree.doc.detach(*old).map_err(error)?;
                    }
                    if !text.is_empty() {
                        let scratch = tree.scratch()?;
                        let fresh = tree.doc.append_text(scratch, &text).map_err(error)?;
                        tree.doc.insert_at(id, at, fresh).map_err(error)?;
                    }
                }
                group.clear();
            }
            if let Some(c) = child {
                if tree.kind(c) == 1 {
                    normalize(tree, c)?;
                }
            }
        }
        Ok(())
    })
}

pub(super) fn clone_document(n: &Node, values: &[Value]) -> Result<Value, Fault> {
    let [deep] = values else {
        return Err(error("cloneNode expects a boolean"));
    };
    // A DOM can contain qualified names without a bound URI, or several roots
    // after replaceChild(fragment). Serializing and reparsing would lose it.
    let (tree, preserve, legacy_datatypes) = {
        let t = n.tree.borrow();
        (
            if deep.truth() { Some(t.clone()) } else { None },
            t.preserve,
            t.legacy_datatypes,
        )
    };
    let mut doc = XmlDocument::default();
    doc.preserve = preserve;
    doc.legacy_datatypes = legacy_datatypes;
    doc.tree.borrow_mut().legacy_datatypes = legacy_datatypes;
    doc.validate_on_parse = false;
    if let Some(mut tree) = tree {
        tree.dtd.unparsed.clear();
        doc.tree = tree_handle(tree);
    }
    Ok(wrap(XmlObject::Document(doc)))
}

pub(super) fn call(n: &Node, method: &str, values: &[Value]) -> Result<Value, Fault> {
    match (method, values) {
        ("createElement", [name]) => new_node(n, 1, &name.text(), "", ""),
        ("createNode", [kind, name, uri]) => {
            let kind = match kind {
                Value::String(s) => match s.to_ascii_lowercase().as_str() {
                    "element" => 1,
                    "attribute" => 2,
                    "text" => 3,
                    "cdatasection" => 4,
                    "processinginstruction" => 7,
                    "comment" => 8,
                    "documentfragment" => 11,
                    _ => return Err(error("Unknown node type")),
                },
                _ => count(kind)?,
            };
            new_node(n, kind, &name.text(), &uri.text(), "")
        }
        ("createAttribute", [name]) => new_node(n, 2, &name.text(), "", ""),
        ("createProcessingInstruction", [name, data]) => {
            new_node(n, 7, &name.text(), "", &data.text())
        }
        ("createDocumentFragment", []) => new_node(n, 11, "", "", ""),
        ("getAttributeNode", [name]) => Ok(node(
            &n.owner,
            &n.tree,
            n.tree.borrow().attr(n.id, &name.text()),
        )),
        ("removeAttributeNode", [Value::Xml(a)]) => {
            let a = context(a).ok_or_else(|| error("Attribute node expected"))?;
            let mut t = n.tree.borrow_mut();
            if !Arc::ptr_eq(&a.tree, &n.tree)
                || t.kind(a.id) != 2
                || t.doc.parent(a.id) != Some(n.id)
                || t.detached_attributes.contains(&a.id)
            {
                return Err(error("Not an attribute of this element"));
            }
            Ok(node(
                &n.owner,
                &n.tree,
                Some(detach_attribute(n, &mut t, a.id)?),
            ))
        }
        ("setAttributeNode", [Value::Xml(a)]) => {
            attribute_node(n, &context(a).ok_or_else(|| error("Attribute expected"))?)
        }
        ("getElementsByTagName", [name]) => {
            let name = name.text();
            let t = n.tree.borrow();
            let mut ids = Vec::new();
            let mut todo: Vec<_> = t.doc.children(n.id).iter().rev().copied().collect();
            while let Some(id) = todo.pop() {
                if t.kind(id) == 1 && (name == "*" || t.name(id).0 == name) {
                    ids.push(id);
                }
                todo.extend(t.doc.children(id).iter().rev().copied());
            }
            Ok(nodes(n, Selection::Fixed(ids)))
        }
        ("normalize", []) => {
            let mut t = n.tree.borrow_mut();
            normalize(&mut t, n.id)?;
            Ok(Value::Null)
        }
        _ if matches!(
            method,
            "appendData"
                | "substringData"
                | "insertData"
                | "deleteData"
                | "replaceData"
                | "splitText"
        ) =>
        {
            character(n, method, values)
        }
        _ => Err(error("Invalid DOM arguments")),
    }
}

// Fragments are detached containers: insertion moves their children and leaves
// an empty fragment. Validate the whole child sequence before moving any node.
fn validate_fragment(
    dst: &Tree,
    parent: NodeId,
    children: &[(usize, String)],
    reference: Option<NodeId>,
    replace: bool,
) -> Result<usize, Fault> {
    if !matches!(dst.kind(parent), 1 | 9 | 11) {
        return Err(error("Container expected"));
    }
    let position = if let Some(r) = reference {
        dst.doc
            .children(parent)
            .iter()
            .position(|c| *c == r)
            .ok_or_else(|| error("Reference is not a child"))?
    } else {
        dst.doc.children(parent).len()
    };
    if dst.kind(parent) == 9 {
        if !replace {
            let existing = dst.doc.root_element().is_some() as usize;
            if existing + children.iter().filter(|(kind, _)| *kind == 1).count() > 1 {
                return Err(error("Only one root element is allowed"));
            }
        }
        if children.iter().any(|(kind, s)| {
            *kind == 4 || (*kind == 3 && s.chars().any(|c| !matches!(c, ' ' | '\t' | '\n')))
        }) {
            return Err(error("Invalid document character data"));
        }
    }
    Ok(position)
}
pub(super) fn insert_fragment(
    target: &Node,
    source: &Node,
    reference: Option<&Node>,
    method: &str,
    values: &[Value],
) -> Result<Value, Fault> {
    let reference = if method == "appendChild"
        || (method == "insertBefore" && matches!(values.get(1), Some(Value::Null)))
    {
        None
    } else {
        Some(reference.ok_or_else(|| error("Reference expected"))?)
    };
    if reference.is_some_and(|r| !Arc::ptr_eq(&r.tree, &target.tree)) {
        return Err(error("Reference is not a child"));
    }
    let replace = method == "replaceChild";
    let reference = reference.map(|n| n.id);
    if Arc::ptr_eq(&source.tree, &target.tree) {
        let mut t = target.tree.borrow_mut();
        let mut ancestor = Some(target.id);
        while let Some(a) = ancestor {
            if a == source.id {
                return Err(error("A fragment cannot contain itself"));
            }
            ancestor = t.doc.parent(a);
        }
        let children = t.doc.children(source.id).to_vec();
        let kinds = children
            .iter()
            .map(|id| (t.kind(*id), t.text(*id)))
            .collect::<Vec<_>>();
        let pos = validate_fragment(&t, target.id, &kinds, reference, replace)?;
        if replace {
            t.doc.detach(reference.unwrap()).map_err(error)?;
        }
        t.doc
            .insert_fragment_at(target.id, pos, &children)
            .map_err(error)?;
        datatypes::invalidate(&mut t, target.id);
        return Ok(node(
            &target.owner,
            &target.tree,
            if replace { reference } else { Some(source.id) },
        ));
    }
    let mut src = source.tree.borrow_mut();
    let mut dst = target.tree.borrow_mut();
    if src.legacy_datatypes != dst.legacy_datatypes { return Err(error("Nodes belong to different MSXML generations")); }
    let kinds = src
        .doc
        .children(source.id)
        .iter()
        .map(|id| (src.kind(*id), src.text(*id)))
        .collect::<Vec<_>>();
    let pos = validate_fragment(&dst, target.id, &kinds, reference, replace)?;
    let plan = CopyPlan::capture(&src, source.id, true)?;
    let scratch = dst.scratch()?;
    let mut mapping = Vec::new();
    let fresh = match plan.build(&mut dst, scratch, &mut mapping) {
        Ok(id) => id,
        Err(e) => {
            if let Some((_, root)) = mapping.first() {
                let _ = dst.doc.remove(*root);
            }
            clear_metadata(&mut dst, mapping.into_iter().map(|(_, id)| id));
            return Err(e);
        }
    };
    dst.doc.detach(fresh).map_err(error)?;
    if replace {
        dst.doc.detach(reference.unwrap()).map_err(error)?;
    }
    let children = dst.doc.children(fresh).to_vec();
    dst.doc
        .insert_fragment_at(target.id, pos, &children)
        .map_err(error)?;
    datatypes::invalidate(&mut dst, target.id);
    rebind(source, target, &mapping);
    src.doc.remove(source.id).map_err(error)?;
    clear_metadata(&mut src, mapping.iter().map(|(id, _)| *id));
    Ok(node(
        &target.owner,
        &target.tree,
        if replace { reference } else { Some(fresh) },
    ))
}
