//! Compiled XSD schemas own their native allocations and serialize only
//! access to the same compiled schema. Different schemas validate in parallel.
use super::*;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::Mutex;
#[repr(C)]
struct Resource {
    url: *const c_char,
    text: *const c_char,
}
#[repr(C)]
struct Context {
    error: [c_char; 8192],
    resources: *const Resource,
    count: c_int,
}
impl Context {
    fn new() -> Self {
        Self {
            error: [0; 8192],
            resources: std::ptr::null(),
            count: 0,
        }
    }
    fn message(&self) -> String {
        let s = unsafe { CStr::from_ptr(self.error.as_ptr()) }.to_string_lossy();
        if s.is_empty() {
            "Invalid XML schema or document".into()
        } else {
            s.into_owned()
        }
    }
}
unsafe extern "C" {
    fn cx_schema_compile(source: *const c_char, context: *mut Context) -> *mut c_void;
    fn cx_schema_free(schema: *mut c_void);
    fn cx_schema_validate(
        schema: *mut c_void,
        source: *const c_char,
        context: *mut Context,
        defaults: *mut *mut u8,
        length: *mut c_int,
    ) -> c_int;
    fn cx_schema_simple(kind: *const c_char, value: *const c_char) -> c_int;
    fn cx_free_result(result: *mut c_void);
}
struct Owned(*mut c_void);
pub(super) fn simple(kind: &str, value: &str) -> Result<(), String> {
    let kind = CString::new(kind).map_err(|e| e.to_string())?;
    let value = CString::new(value).map_err(|e| e.to_string())?;
    if unsafe { cx_schema_simple(kind.as_ptr(), value.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err("Invalid XML lexical value".into())
    }
}
unsafe impl Send for Owned {}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { cx_schema_free(self.0) }
    }
}
pub(super) struct Schema(Mutex<Owned>);
impl Schema {
    pub(super) fn compile(
        source: &str,
        resources: &schema_cache::Resources,
    ) -> Result<Self, Fault> {
        crate::execution::check()?;
        let source = CString::new(source).map_err(dom::error)?;
        let strings = resources
            .iter()
            .map(|(k, v)| {
                Ok((
                    CString::new(k.as_str()).map_err(dom::error)?,
                    CString::new(v.as_ref()).map_err(dom::error)?,
                ))
            })
            .collect::<Result<Vec<_>, Fault>>()?;
        let resources = strings
            .iter()
            .map(|(k, v)| Resource {
                url: k.as_ptr(),
                text: v.as_ptr(),
            })
            .collect::<Vec<_>>();
        let mut context = Context::new();
        context.resources = resources.as_ptr();
        context.count = resources.len() as c_int;
        let ptr = unsafe { cx_schema_compile(source.as_ptr(), &mut context) };
        if ptr.is_null() {
            return Err(dom::error(context.message()));
        }
        let result = Self(Mutex::new(Owned(ptr)));
        crate::execution::check()?;
        Ok(result)
    }
    pub(super) fn validate(&self, source: &str) -> Result<String, String> {
        crate::execution::check().map_err(|e| e.to_string())?;
        let source = CString::new(source).map_err(|e| e.to_string())?;
        let mut context = Context::new();
        let schema = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut defaults = std::ptr::null_mut();
        let mut length = 0;
        let code = unsafe {
            cx_schema_validate(
                schema.0,
                source.as_ptr(),
                &mut context,
                &mut defaults,
                &mut length,
            )
        };
        let metadata = if defaults.is_null() {
            String::new()
        } else {
            let text = unsafe {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    defaults,
                    length.max(0) as usize,
                ))
                .into_owned()
            };
            unsafe { cx_free_result(defaults.cast()) };
            text
        };
        crate::execution::check().map_err(|e| e.to_string())?;
        if code == 0 {
            Ok(metadata)
        } else {
            Err(context.message())
        }
    }
}
impl Runtime<'_> {
    pub(super) fn xml_schema_resources(
        &mut self,
        source: &str,
        origin: &str,
        cache: &Handle,
        resolve: bool,
    ) -> Result<(String, schema_cache::Resources), Fault> {
        struct Resolver<'a> {
            cache: &'a Handle,
            resources: schema_cache::Resources,
            names: HashMap<String, String>,
            resolve: bool,
        }
        fn prepare(
            rt: &mut Runtime<'_>,
            source: &str,
            origin: &str,
            resolver: &mut Resolver<'_>,
            depth: usize,
        ) -> Result<String, Fault> {
            crate::execution::check()?;
            if depth > 64 || resolver.resources.len() > 1024 {
                return Err(dom::error("Schema dependency graph is too large"));
            }
            let mut tree = dom::Tree::parse(source, true).map_err(dom::error)?;
            let ids = tree
                .doc
                .descendants()
                .filter(|i| {
                    tree.doc.element_name(*i).is_some_and(|n| {
                        n.namespace.as_deref() == Some("http://www.w3.org/2001/XMLSchema")
                            && matches!(n.local.as_str(), "import" | "include" | "redefine")
                    })
                })
                .collect::<Vec<_>>();
            for id in ids {
                let location = tree.doc.attribute(id, "schemaLocation").map(str::to_string);
                let namespace = tree
                    .doc
                    .attribute(id, "namespace")
                    .unwrap_or("")
                    .to_string();
                let uri = if let Some(location) = location {
                    if !resolver.resolve {
                        return Err(dom::error("External schema resolution is disabled"));
                    }
                    let path = std::path::Path::new(&location);
                    let path = if path.is_absolute() || origin.is_empty() {
                        path.to_path_buf()
                    } else {
                        std::path::Path::new(origin)
                            .parent()
                            .unwrap_or(std::path::Path::new(""))
                            .join(path)
                    };
                    let key = path.to_string_lossy().to_string();
                    if let Some(uri) = resolver.names.get(&key) {
                        uri.clone()
                    } else {
                        let text = rt.xml_file_text(&key)?;
                        let uri = schema_cache::resource_uri();
                        resolver.names.insert(key.clone(), uri.clone());
                        resolver.resources.insert(uri.clone(), Arc::from(""));
                        let text = prepare(rt, &text, &key, resolver, depth + 1)?;
                        resolver.resources.insert(uri.clone(), text.into());
                        uri
                    }
                } else if let Some(entry) = schema_cache::lookup(resolver.cache, &namespace) {
                    // This schema's imports were resolved at add time. Reuse
                    // that immutable snapshot instead of reopening the files.
                    entry.bind(&mut resolver.resources)?
                } else {
                    continue;
                };
                tree.doc
                    .set_attribute(id, None, "schemaLocation", &uri)
                    .map_err(dom::error)?;
            }
            Ok(tree.file_xml())
        }
        let mut resolver = Resolver {
            cache,
            resources: BTreeMap::new(),
            names: HashMap::new(),
            resolve,
        };
        let prepared = prepare(self, source, origin, &mut resolver, 0)?;
        Ok((prepared, resolver.resources))
    }
}
