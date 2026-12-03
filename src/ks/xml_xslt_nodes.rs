//! Stable native document ownership for node-set XSLT parameters.
use super::*;
use std::collections::HashMap;

#[repr(C)]
pub(super) struct NativeDocument {
    xml: *const c_char,
    base: *const c_char,
    owner: c_int,
    empty: c_int,
}
#[repr(C)]
pub(super) struct NativeNode {
    document: c_int,
    path: *const c_char,
}
struct Document {
    xml: CString,
    base: CString,
    owner: c_int,
    empty: bool,
}
pub(super) struct Graph {
    docs: Vec<Document>,
    paths: Vec<Vec<(usize, CString)>>,
}
impl Graph {
    pub fn new(input: &Snapshot, params: &[Parameter]) -> Result<Self, Fault> {
        let mut result = Self {
            docs: vec![Document {
                xml: c("")?, // The native adapter already owns input document 0.
                base: c("")?,
                owner: -1,
                empty: false,
            }],
            paths: Vec::new(),
        };
        let mut indices = HashMap::from([((input.tree_key, None), 0usize)]);
        for param in params {
            let mut paths = Vec::new();
            for h in param.nodes.iter().flatten() {
                crate::execution::check()?;
                let n = dom::context(h)
                    .ok_or_else(|| dom::error("XSLT XML parameter is unavailable"))?;
                let tree_key = Arc::as_ptr(&n.tree) as usize;
                let base = match &*n.owner.borrow() {
                    XmlObject::Document(d) => d.source_path.clone().unwrap_or_default(),
                    _ => String::new(),
                };
                let view = n
                    .tree
                    .borrow()
                    .xslt_view(n.id, !indices.contains_key(&(tree_key, None)))?;
                let owner = if let Some(&i) = indices.get(&(tree_key, None)) {
                    i
                } else {
                    let index = result.docs.len();
                    result.docs.push(Document {
                        xml: c(&view.owner_xml)?,
                        base: c(&base)?,
                        owner: -1,
                        empty: view.owner_xml.trim().is_empty(),
                    });
                    indices.insert((tree_key, None), index);
                    index
                };
                let index = if let Some((id, xml)) = view.detached {
                    if let Some(&i) = indices.get(&(tree_key, Some(id))) {
                        i
                    } else {
                        let i = result.docs.len();
                        result.docs.push(Document {
                            xml: c(&xml)?,
                            base: c(&base)?,
                            owner: owner as c_int,
                            empty: false,
                        });
                        indices.insert((tree_key, Some(id)), i);
                        i
                    }
                } else {
                    owner
                };
                paths.push((index, c(&view.path)?));
            }
            result.paths.push(paths);
        }
        Ok(result)
    }
    pub fn documents(&self) -> Vec<NativeDocument> {
        self.docs
            .iter()
            .map(|d| NativeDocument {
                xml: d.xml.as_ptr(),
                base: d.base.as_ptr(),
                owner: d.owner,
                empty: d.empty as c_int,
            })
            .collect()
    }
    pub fn nodes(&self) -> Vec<Vec<NativeNode>> {
        self.paths
            .iter()
            .map(|paths| {
                paths
                    .iter()
                    .map(|(i, p)| NativeNode {
                        document: *i as c_int,
                        path: p.as_ptr(),
                    })
                    .collect()
            })
            .collect()
    }
}
