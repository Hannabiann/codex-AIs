//! DTD slow path. Ordinary XML keeps the existing parser and allocation path.
use super::*;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
#[repr(C)]
struct Run {
    user: *mut c_void,
    cancelled: extern "C" fn(*mut c_void) -> c_int,
    load: extern "C" fn(*mut c_void, *const c_char, c_int) -> *mut c_char,
    free_text: extern "C" fn(*mut c_char),
    allow_scripts: c_int,
    error: [c_char; 8192],
}
type Emit = extern "C" fn(
    *mut c_void,
    c_int,
    c_int,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    c_int,
) -> c_int;
unsafe extern "C" {
    fn cx_dtd_parse(
        text: *const c_char,
        base: *const c_char,
        validate: c_int,
        resolve: c_int,
        run: *mut Run,
        emit: Option<Emit>,
        user: *mut c_void,
    ) -> c_int;
}
fn text(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}
pub(in super::super) fn contains(source: &str) -> bool {
    declaration(source).is_some()
}
fn declaration(source: &str) -> Option<&str> {
    let mut p = source.trim_start_matches('\u{feff}').trim_start();
    loop {
        let (start, end) = if p.starts_with("<!--") {
            (4, "-->")
        } else if p.starts_with("<?") {
            (2, "?>")
        } else {
            break;
        };
        p = p[start + p[start..].find(end)? + end.len()..].trim_start();
    }
    if !p.starts_with("<!DOCTYPE") {
        return None;
    }
    let (mut quote, mut depth) = (None, 0);
    for (i, c) in p.char_indices().skip(9) {
        if let Some(q) = quote {
            if c == q {
                quote = None
            }
        } else {
            match c {
                '\'' | '"' => quote = Some(c),
                '[' => depth += 1,
                ']' => depth -= 1,
                '>' if depth == 0 => return Some(&p[..=i]),
                _ => {}
            }
        }
    }
    Some(p)
}
struct State<'a, 'db> {
    rt: Option<&'a mut Runtime<'db>>,
    tree: Tree,
    stack: Vec<NodeId>,
    declaration: String,
    error: Option<String>,
    resources: BTreeMap<String, String>,
}
extern "C" fn cancelled(_: *mut c_void) -> c_int {
    crate::execution::cancelled() as c_int
}
extern "C" fn free_text(p: *mut c_char) {
    if !p.is_null() {
        unsafe { drop(CString::from_raw(p)) }
    }
}
extern "C" fn resource(user: *mut c_void, url: *const c_char, _: c_int) -> *mut c_char {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let s = unsafe { &mut *(user as *mut State<'_, '_>) };
        let url = text(url);
        let result = if let Some(v) = s.resources.get(&url) {
            Ok(v.clone())
        } else if let Some(rt) = s.rt.as_deref_mut() {
            xslt::local_name(&url)
                .and_then(|name| rt.xml_file_text(&name))
                .map_err(|e| e.to_string())
        } else {
            Err("External DTD resource is unavailable".into())
        };
        match result.and_then(|v| {
            s.resources.insert(url, v.clone());
            CString::new(v).map_err(|e| e.to_string())
        }) {
            Ok(v) => v.into_raw(),
            Err(e) => {
                s.error = Some(e);
                std::ptr::null_mut()
            }
        }
    }))
    .unwrap_or(std::ptr::null_mut())
}
extern "C" fn emit(
    user: *mut c_void,
    kind: c_int,
    depth: c_int,
    name: *const c_char,
    prefix: *const c_char,
    ns: *const c_char,
    value: *const c_char,
    raw: *const c_char,
    specified: c_int,
) -> c_int {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let s = unsafe { &mut *(user as *mut State<'_, '_>) };
        let r = (|| -> Result<(), String> {
            crate::execution::check().map_err(|e| e.to_string())?;
            if s.tree.doc.len() > 1_000_000 {
                return Err("XML node limit".into());
            }
            let depth = depth as usize;
            let parent = *s.stack.get(depth - 1).ok_or("DTD node depth")?;
            let (name, prefix, ns, value, raw) =
                (text(name), text(prefix), text(ns), text(value), text(raw));
            if kind == 19 {
                let qualified = if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}:{name}")
                };
                if let Some(id) = s.tree.attr(parent, &qualified) {
                    s.tree.default_values.insert(id, value);
                }
                return Ok(());
            }
            let namespace = if ns.is_empty() {
                None
            } else {
                Some(ns.as_str())
            };
            let parent_kind = s.tree.kind(parent);
            let virtual_parent = parent_kind == 10;
            let backing_parent = if virtual_parent {
                if kind == 2 { s.tree.dtd_attribute_holder()? }
                else { s.tree.scratch().map_err(|e| e.to_string())? }
            } else { parent };
            let id = match kind {
                1 => s.tree.doc.append_element(backing_parent, namespace, &name),
                2 => {
                    s.tree
                        .doc
                        .set_attribute(backing_parent, namespace, &name, &value)
                        .map_err(|e| e.to_string())?;
                    Ok(*s
                        .tree
                        .doc
                        .attribute_nodes(backing_parent)
                        .last()
                        .ok_or("DTD attribute missing")?)
                }
                3 | 4 => s.tree.doc.append_text(backing_parent, &value),
                5 | 6 | 12 => s.tree.doc.append_element(backing_parent, None, "dtd-node"),
                7 => s.tree.doc.append_pi(backing_parent, &name, &value),
                8 => s.tree.doc.append_comment(backing_parent, &value),
                10 => s.tree.doc.append_pi(backing_parent, "codex-doctype", ""),
                18 => {
                    s.tree
                        .doc
                        .declare_namespace(
                            parent,
                            if name.is_empty() {
                                None
                            } else {
                                Some(name.as_str())
                            },
                            &value,
                        )
                        .map_err(|e| e.to_string())?;
                    return Ok(());
                }
                _ => return Err(format!("DTD node kind {kind} is not implemented")),
            }
            .map_err(|e| e.to_string())?;
            if virtual_parent { s.tree.dtd_attach(parent, id, kind == 2)?; }
            if matches!(kind, 1 | 2) {
                let qualified = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}:{name}")
                };
                s.tree
                    .names
                    .insert(id, (qualified, name.clone(), prefix, ns));
            }
            if kind == 4 {
                s.tree.cdata.insert(id);
            }
            if kind == 5 {
                s.tree
                    .special
                    .insert(id, (5, name.clone(), format!("&{name};")));
            }
            if kind == 10 {
                s.tree.special.insert(id, (10, name, s.declaration.clone()));
            } else if matches!(kind, 6 | 12) {
                s.tree.special.insert(id, (kind as usize, name, String::new()));
                if specified == 0 { s.tree.dtd.unparsed.insert(id); }
            }
            if kind == 2 {
                if matches!(parent_kind, 6 | 10 | 12) { s.tree.dtd_attribute_text(id, &value)?; }
                if specified == 0 {
                    s.tree.default_attributes.insert(id);
                    s.tree.default_values.insert(id, value);
                } else {
                    s.tree
                        .raw_attributes
                        .insert(id, (raw.replace('"', "&quot;"), value));
                }
            }
            if !matches!(kind, 2 | 18) {
                s.stack.truncate(depth);
                s.stack.push(id);
            }
            Ok(())
        })();
        match r {
            Ok(()) => 1,
            Err(e) => {
                s.error = Some(e);
                0
            }
        }
    }))
    .unwrap_or(0)
}
fn code(code: i32) -> u32 {
    match code {
        205 => (-1072898036i32) as u32,
        26 | 27 => (-1072898046i32) as u32,
        89 => (-1072898045i32) as u32,
        503 | 504 | 515 | 528 => (-1072898031i32) as u32,
        518 => (-1072898016i32) as u32,
        513 => (-1072897536i32) as u32,
        _ => NOT_WELL_FORMED,
    }
}
pub(in super::super) fn parse(
    rt: Option<&mut Runtime<'_>>,
    source: &str,
    base: &str,
    preserve: bool,
    validate: bool,
    resolve: bool,
    resources: BTreeMap<String, String>,
) -> Result<Tree, ParseError> {
    let decl =
        declaration(source).ok_or_else(|| ParseError::new(NOT_WELL_FORMED, "DOCTYPE expected"))?;
    // MSXML rejects parameter-entity references in the internal subset,
    // including references between declarations. Quoted literals are not uses.
    let mut quote = None;
    let mut comment_end = 0;
    for (i, c) in decl.char_indices() {
        if i < comment_end {
            continue;
        }
        if quote.is_none() && decl[i..].starts_with("<!--") {
            comment_end = decl[i + 4..]
                .find("-->")
                .map_or(decl.len(), |n| i + 4 + n + 3);
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else if c == '\'' || c == '"' {
            quote = Some(c);
        } else if c == '%'
            && decl[i + 1..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_' || c == ':')
        {
            return Err(ParseError::new(
                (-1072896678i32) as u32,
                "Parameter entities are not allowed in internal markup declarations",
            ));
        }
    }
    let source_c =
        CString::new(source).map_err(|e| ParseError::new(NOT_WELL_FORMED, e.to_string()))?;
    let base = CString::new(base).map_err(|e| ParseError::new(NOT_WELL_FORMED, e.to_string()))?;
    let tree = Tree::new(oxml::Document::empty(), "", preserve);
    let root = tree.doc.root();
    let mut state = State {
        rt,
        tree,
        stack: vec![root],
        declaration: decl.into(),
        error: None,
        resources,
    };
    let ptr = &mut state as *mut _ as *mut c_void;
    let mut run = Run {
        user: ptr,
        cancelled,
        load: resource,
        free_text,
        allow_scripts: 0,
        error: [0; 8192],
    };
    let result = unsafe {
        cx_dtd_parse(
            source_c.as_ptr(),
            base.as_ptr(),
            validate as c_int,
            resolve as c_int,
            &mut run,
            Some(emit),
            ptr,
        )
    };
    if result != 0 || state.error.is_some() {
        return Err(ParseError::new(
            code(result),
            state.error.unwrap_or_else(|| text(run.error.as_ptr())),
        ));
    }
    state.tree.strip_whitespace();
    state.tree.finish_declarations();
    state
        .tree
        .set_declaration(source)
        .map_err(|e| ParseError::new(NOT_WELL_FORMED, e))?;
    state.tree.dtd_resources = state.resources;
    Ok(state.tree)
}
impl Tree {
    pub(in super::super) fn has_dtd(&self) -> bool {
        self.special.values().any(|v| v.0 == 10)
    }
    pub(super) fn expanded(&self) -> Self {
        let mut tree = self.clone();
        let ids: Vec<_> = tree
            .doc
            .nodes()
            .filter(|id| tree.special.contains_key(id))
            .collect();
        for id in ids.into_iter().rev() {
            if let Some(parent) = tree.doc.parent(id) {
                if tree.kind(id) == 5 {
                    let pos = tree
                        .doc
                        .children(parent)
                        .iter()
                        .position(|x| *x == id)
                        .expect("DTD reference parent");
                    for (i, child) in tree.doc.children(id).to_vec().into_iter().enumerate() {
                        tree.doc
                            .insert_at(parent, pos + i, child)
                            .expect("DTD expansion insertion");
                    }
                }
                tree.doc.detach(id).expect("DTD expansion detachment");
            }
        }
        tree.special.clear();
        tree.dtd = declarations::Declarations::default();
        tree.default_attributes.clear();
        tree.raw_attributes.clear();
        tree
    }
}
