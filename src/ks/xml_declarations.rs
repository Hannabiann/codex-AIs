//! DTD declaration views live in the same arena/generation as other XML nodes.
//! The XPath backend has no DTD containers or attribute children, so only those
//! relationships are held here; ordinary XML retains its existing fast path.
use super::*;

#[derive(Clone, Default)]
pub(super) struct Declarations {
    pub children: HashMap<NodeId, Vec<NodeId>>,
    pub parents: HashMap<NodeId, NodeId>,
    pub attributes: HashMap<NodeId, Vec<NodeId>>,
    pub unparsed: HashSet<NodeId>,
}
impl Declarations {
    pub fn remove(&mut self, id: NodeId) {
        self.children.remove(&id);
        self.parents.remove(&id);
        self.attributes.remove(&id);
        self.unparsed.remove(&id);
    }
}
impl Tree {
    pub(super) fn ensure_attribute_child(&mut self, id: NodeId) -> Result<(), String> {
        if !self.dtd.children.contains_key(&id) {
            let text = self.text(id);
            self.dtd_attribute_text(id, &text)?;
        }
        Ok(())
    }
    pub(super) fn set_attribute_value(&mut self, id: NodeId, value: &str) -> Result<(), Fault> {
        let parent = self
            .doc
            .parent(id)
            .ok_or_else(|| error("Detached attribute"))?;
        let (_, local, _, ns) = self.name(id);
        if ns == "http://www.w3.org/2000/xmlns/" {
            self.doc
                .declare_namespace(
                    parent,
                    if local.is_empty() { None } else { Some(&local) },
                    value,
                )
                .map_err(error)?;
        } else {
            self.doc
                .set_attribute(
                    parent,
                    if ns.is_empty() { None } else { Some(&ns) },
                    &local,
                    value,
                )
                .map_err(error)?;
        }
        self.default_attributes.remove(&id);
        self.raw_attributes.remove(&id);
        Ok(())
    }
    pub(super) fn replace_attribute_child(&mut self, id: NodeId, value: &str) -> Result<(), Fault> {
        if let Some(children) = self.dtd.children.remove(&id) {
            for child in children {
                self.dtd.parents.remove(&child);
            }
            self.dtd_attribute_text(id, value).map_err(error)?;
        }
        Ok(())
    }
    pub(super) fn children(&self, id: NodeId) -> &[NodeId] {
        self.dtd
            .children
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or_else(|| self.doc.children(id))
    }
    pub(super) fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.dtd
            .parents
            .get(&id)
            .copied()
            .or_else(|| self.doc.parent(id))
    }
    pub(super) fn dtd_attach(
        &mut self,
        parent: NodeId,
        id: NodeId,
        attribute: bool,
    ) -> Result<(), String> {
        if attribute {
            self.dtd.attributes.entry(parent).or_default().push(id);
        } else {
            self.doc.detach(id).map_err(|e| e.to_string())?;
            self.dtd.children.entry(parent).or_default().push(id);
        }
        self.dtd.parents.insert(id, parent);
        Ok(())
    }
    pub(super) fn dtd_attribute_holder(&mut self) -> Result<NodeId, String> {
        let scratch = self.scratch().map_err(|e| e.to_string())?;
        let holder = self
            .doc
            .append_element(scratch, None, "dtd-attributes")
            .map_err(|e| e.to_string())?;
        self.doc.detach(holder).map_err(|e| e.to_string())?;
        Ok(holder)
    }
    pub(super) fn dtd_attribute_text(&mut self, id: NodeId, value: &str) -> Result<(), String> {
        let scratch = self.scratch().map_err(|e| e.to_string())?;
        let text = self
            .doc
            .append_text(scratch, value)
            .map_err(|e| e.to_string())?;
        self.dtd_attach(id, text, false)
    }
    fn declaration_attribute(&self, id: NodeId, name: &str) -> String {
        self.ids(&Selection::Attributes(id))
            .into_iter()
            .find(|a| self.name(*a).0 == name)
            .map(|a| self.text(a))
            .unwrap_or_default()
    }
    pub(super) fn declaration_property(&self, id: NodeId, key: &str) -> Value {
        if !matches!(self.kind(id), 6 | 12) || (key == "notationName" && self.kind(id) == 12) {
            return Value::Null;
        }
        string(self.declaration_attribute(
            id,
            match key {
                "publicId" => "PUBLIC",
                "systemId" => "SYSTEM",
                _ => "NDATA",
            },
        ))
    }
    pub(super) fn definition(&self, id: NodeId) -> Option<NodeId> {
        let (kind, name) = match self.kind(id) {
            5 => (6, self.name(id).0),
            6 => (12, self.declaration_attribute(id, "NDATA")),
            _ => return None,
        };
        if name.is_empty() {
            return None;
        }
        let mut at = self.parent(id);
        let mut root = None;
        while let Some(p) = at {
            if self.kind(p) == 10 {
                root = Some(p);
                break;
            }
            at = self.parent(p);
        }
        let root = root.or_else(|| {
            self.doc
                .children(self.doc.root())
                .iter()
                .copied()
                .find(|p| self.kind(*p) == 10)
        })?;
        self.children(root)
            .iter()
            .copied()
            .find(|p| self.kind(*p) == kind && self.name(*p).0 == name)
    }
    pub(super) fn refresh_declaration(&mut self, id: NodeId) {
        let kind = self.kind(id);
        let mut xml = format!(
            "<!{} {}",
            if kind == 6 { "ENTITY" } else { "NOTATION" },
            self.name(id).0
        );
        let attrs = self.ids(&Selection::Attributes(id));
        if !attrs.is_empty() {
            let mut public = false;
            for a in attrs {
                let name = self.name(a).0;
                let value = self.text(a).replace('"', "&quot;");
                if name == "SYSTEM" && public {
                    xml.push_str(&format!(" \"{value}\""));
                } else if name == "NDATA" {
                    xml.push_str(&format!(" NDATA {value}"));
                } else {
                    xml.push_str(&format!(" {name} \"{value}\""));
                }
                if name == "PUBLIC" {
                    public = true;
                }
            }
        } else if kind == 6 {
            xml.push_str(" \"");
            for child in self.children(id) {
                match self.kind(*child) {
                    3 => xml.push_str(
                        &self
                            .text(*child)
                            .replace('&', "&amp;")
                            .replace('<', "&lt;")
                            .replace('"', "&quot;"),
                    ),
                    5 => xml.push_str(&self.xml(*child, false)),
                    _ => {}
                }
            }
            xml.push('"');
        }
        xml.push('>');
        self.special.get_mut(&id).expect("DTD declaration").2 = xml;
    }
    pub(super) fn finish_declarations(&mut self) {
        let ids: Vec<_> = self
            .special
            .iter()
            .filter_map(|(id, (kind, _, _))| matches!(kind, 6 | 12).then_some(*id))
            .collect();
        for id in ids {
            self.refresh_declaration(id);
        }
        let roots: Vec<_> = self
            .special
            .iter()
            .filter_map(|(id, (kind, _, _))| (*kind == 10).then_some(*id))
            .collect();
        for root in roots {
            if self
                .children(root)
                .iter()
                .any(|id| self.kind(*id) == 6 && self.dtd.unparsed.contains(id))
            {
                self.dtd.unparsed.insert(root);
            }
        }
    }
}

pub(in super::super) fn interface_name(object: &XmlObject) -> Option<&'static str> {
    match object {
        XmlObject::Node(n) => {
            let n = n.borrow();
            let names = n.tree.interfaces.borrow();
            names.get(&n.id).copied()
        }
        XmlObject::Nodes(Nodes {
            selection: Collection::Declarations(..),
            ..
        }) => Some("IXMLDOMNamedNodeMap"),
        _ => None,
    }
}

pub(super) fn type_name(kind: usize) -> Option<&'static str> {
    match kind {
        6 => Some("IXMLDOMEntity"),
        10 => Some("IXMLDOMDocumentType"),
        12 => Some("IXMLDOMNotation"),
        _ => None,
    }
}
