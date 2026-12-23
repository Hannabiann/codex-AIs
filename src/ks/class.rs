//! Native KS built-in Class objects (distinct from user function prototypes).
//! Class fields are shared by instances and by the directory's KS executors.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) const ROOT: &str = "\0builtin_classes";
const TAG: &str = "\0ks_class";
const META: &str = "\0class_meta";
// The constructor registered under Message is a factory. Its instances
// share another Class with the same display name and independent fields.
const MESSAGE_INSTANCE: &str = "\0message_instance";
const KINDS: &[&str] = &[
    "String",
    "number",
    "Boolean",
    "Object",
    "Array",
    "OLEarray",
    "Date",
    "LongDouble",
    "Document",
    "Stream",
    "SQLStream",
    "Connection",
    "Application",
    "Request",
    "RegistryRoot",
    "RegistryKey",
    "RegistryValue",
    "DataBase",
    "VirtualDir",
    "BaseVirtualDir",
    "Signal",
    "ExtendedConfig",
    "AuthParam",
    "Volume",
    "File",
    "FilePath",
    "INetAddr",
    "List",
    "Arguments",
    "JDBCResult",
    "Error",
    "TextFld",
    "LinkField",
    "SynchronousOLEobject",
    "Mail",
    "Message",
    MESSAGE_INSTANCE,
];

#[derive(Default)]
struct Cache {
    revision: u64,
    // One cheap negative lookup for ordinary KS fields; rebuilding is needed
    // only after a Class mutation, not after each document or SQL operation.
    fields: HashMap<String, HashMap<String, Value>>,
}
pub(super) struct State {
    root: Object,
    pub(super) revision: Arc<AtomicU64>,
    cache: RefCell<Cache>,
}
impl State {
    pub(super) fn new() -> Self {
        let root = Rc::new(RefCell::new(HashMap::new()));
        for kind in KINDS {
            let name = if *kind == MESSAGE_INSTANCE {
                "Message"
            } else {
                *kind
            };
            root.borrow_mut().insert(
                (*kind).into(),
                Value::Object(Rc::new(RefCell::new(HashMap::from([
                    (TAG.into(), Value::String(name.into())),
                    ("\0typename".into(), Value::String("Class".into())),
                ])))),
            );
        }
        root.borrow_mut().insert(
            META.into(),
            Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
                (META.into(), Value::Bool(true)),
                ("\0text".into(), Value::String("Class".into())),
            ])))),
        );
        root.borrow_mut().insert(
            "\0native_meta".into(),
            Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
                (META.into(), Value::Bool(true)),
                ("\0text".into(), Value::String("Class".into())),
            ])))),
        );
        Self {
            root,
            revision: Arc::new(AtomicU64::new(1)),
            cache: RefCell::new(Cache::default()),
        }
    }
    pub(super) fn root(&self) -> Value {
        Value::Object(self.root.clone())
    }
    pub(super) fn bind(&mut self, root: Value, revision: Arc<AtomicU64>) -> Result<(), Fault> {
        let Value::Object(root) = root else {
            return Err("KS Class registry missing".into());
        };
        self.root = root;
        self.revision = revision;
        *self.cache.borrow_mut() = Cache::default();
        Ok(())
    }
    pub(super) fn changed(&self) {
        self.revision.fetch_add(1, Ordering::Release);
    }
    pub(super) fn end_request(&self) {
        *self.cache.borrow_mut() = Cache::default();
    }
    fn refresh(&self) -> Result<(), Fault> {
        let revision = self.revision.load(Ordering::Acquire);
        if self.cache.borrow().revision == revision {
            return Ok(());
        }
        shared_graph::refresh(&self.root)?;
        let mut fields: HashMap<String, HashMap<String, Value>> = HashMap::new();
        for (kind, value) in self.root.borrow().iter() {
            let Value::Object(object) = value else {
                continue;
            };
            shared_graph::refresh(object)?;
            for (key, value) in object.borrow().iter().filter(|(k, _)| !k.starts_with('\0')) {
                fields
                    .entry(key.clone())
                    .or_default()
                    .insert(kind.clone(), value.clone());
            }
        }
        *self.cache.borrow_mut() = Cache { revision, fields };
        Ok(())
    }
    fn class(&self, kind: &str) -> Option<Value> {
        self.root.borrow().get(kind).cloned()
    }
    // A worker clears its local graph mirrors at the end of every request.
    // A bare constructor can be the first access to this registry on reuse.
    pub(super) fn resolve(&self, kind: &str) -> Result<Value, Fault> {
        self.refresh()?;
        self.class(kind).ok_or_else(|| Fault::api(7010, ""))
    }
    pub(super) fn global(&self, key: &str) -> Result<Option<Value>, Fault> {
        // Only names exported as global constructors are visible here.
        // A host instance can have a Class without a global of that name.
        let kind = match key {
            "Number" => "number",
            "Object" | "String" | "Array" | "Boolean" | "Document" | "DataBase" |
            "Date" | "Signal" | "Mail" | "List" | "LongDouble" | "File" | "FilePath" |
            "Message" | "INetAddr" | "OLEarray" | "SynchronousOLEobject" => key,
            _ => return Ok(None),
        };
        self.refresh()?;
        Ok(self.class(kind))
    }
    pub(super) fn instance_of(&self, value: &Value, class: &Value) -> Result<bool, Fault> {
        self.refresh()?;
        if is_meta(class) {
            return Ok(name(value).is_some());
        }
        Ok(kind(value)
            .and_then(|key| self.class(key))
            .is_some_and(|actual| equal(&actual, class)))
    }
    pub(super) fn member(&self, base: &Value, key: &str) -> Result<Option<Value>, Fault> {
        self.refresh()?;
        if let Value::Native(n) = base {
            if n == "Object" {
                return self.member(&self.resolve("Object")?, key);
            }
        }
        if let Some(kind) = name(base) {
            if key == "valueOf" {
                return Ok(Some(base.clone()));
            }
            if matches!(key, "prototype" | "constructor") {
                return Ok(self.root.borrow().get(META).cloned());
            }
            if kind == "number" {
                return Ok(Some(Value::Null));
            }
            let Value::Object(object) = base else {
                unreachable!()
            };
            return Ok(Some(Runtime::property(object, key)?.unwrap_or(Value::Null)));
        }
        if key == "prototype" || key == "constructor" {
            if let Value::Native(n) = base {
                // String is the same Class as string instances. Other native
                // constructor wrappers retain their existing dispatch object.
                if n == "String" {
                    return Ok(self.root.borrow().get(META).cloned());
                }
                if matches!(n.as_str(), "Number" | "Boolean" | "Array") {
                    return Ok(self.root.borrow().get("\0native_meta").cloned());
                }
            }
            if let Some(kind) = kind(base) {
                return Ok(self.class(kind));
            }
        }
        if builtin(base, key) {
            return Ok(None);
        }
        let cache = self.cache.borrow();
        let Some(types) = cache.fields.get(key) else {
            return Ok(None);
        };
        Ok(kind(base).and_then(|kind| types.get(kind)).cloned())
    }
    pub(super) fn target(&self, base: &Value, key: &str) -> Result<Option<Value>, Fault> {
        if matches!(base, Value::Native(n) if n == "Object") {
            self.refresh()?;
            return Ok(self.class("Object"));
        }
        if name(base).is_some() || builtin(base, key) {
            return Ok(None);
        }
        self.refresh()?;
        let cache = self.cache.borrow();
        let Some(types) = cache.fields.get(key) else {
            return Ok(None);
        };
        Ok(kind(base)
            .filter(|kind| types.contains_key(*kind))
            .and_then(|kind| self.class(kind)))
    }
}
pub(super) fn name(value: &Value) -> Option<String> {
    match value {
        Value::Object(object) => match object.borrow().get(TAG) {
            Some(Value::String(kind)) => Some(kind.to_string()),
            _ => None,
        },
        _ => None,
    }
}
pub(super) fn is_meta(value: &Value) -> bool {
    matches!(value, Value::ReadOnlyObject(object) if object.borrow().contains_key(META))
}
fn kind(value: &Value) -> Option<&'static str> {
    Some(match value {
        Value::String(_) => "String",
        Value::Number(_) => "number",
        Value::Bool(_) => "Boolean",
        Value::Scalar(s) => {
            if matches!(**s, boxed_scalar::Scalar::Boolean(_)) {
                "Boolean"
            } else {
                "number"
            }
        }
        Value::Array(_) => "Array",
        Value::Object(o) | Value::ReadOnlyObject(o) if web_request::directory_type(o).is_some() => {
            return web_request::directory_type(o);
        }
        Value::Object(o) if matches!(o.borrow().get("\0typename"),
            Some(Value::String(t)) if t.borrow().as_str() == "Connection") => "Connection",
        Value::ReadOnlyObject(o) if o.borrow().contains_key("\0globals") => "Object",
        Value::ReadOnlyObject(o) if matches!(o.borrow().get("\0typename"), Some(Value::String(n)) if n.borrow().as_str()=="ExtendedConfig") => "ExtendedConfig",
        Value::ReadOnlyObject(o) if matches!(o.borrow().get("\0typename"), Some(Value::String(n)) if n.borrow().as_str()=="AuthParam") => "AuthParam",
        Value::Object(o)
            if {
                let o = o.borrow();
                !o.contains_key("\0constructor")
                    && !o.contains_key("\0prototype")
                    && !o.contains_key("\0typename")
            } =>
        {
            "Object"
        }
        Value::Date(_) => "Date",
        Value::Signal(_) => "Signal",
        Value::Decimal(_) => "LongDouble",
        Value::Document(..) | Value::EditDocument(_) | Value::TempDocument(_) => "Document",
        Value::ReadStream(s) if s.borrow().sql.is_some() => "SQLStream",
        Value::ReadStream(_)
        | Value::TextStream(_)
        | Value::RichStream(_)
        | Value::File(_)
        | Value::LogFile(_)
        | Value::HttpOutput => "Stream",
        Value::Application(_) => "Application",
        Value::ReadOnlyObject(o) if matches!(o.borrow().get("\0typename"), Some(Value::String(n)) if &*n.borrow().as_str()=="Request") => {
            "Request"
        }
        Value::Native(n) if n == "Application" => "Application",
        Value::Native(n) if n == "Request" => "Request",
        Value::RegistryKey(key) => {
            if key.root {
                "RegistryRoot"
            } else {
                "RegistryKey"
            }
        }
        Value::RegistryValue(_) => "RegistryValue",
        Value::Database(_) => "DataBase",
        Value::Volume(..) => "Volume",
        Value::FilePath(_) => "FilePath",
        Value::InetAddr(_) => "INetAddr",
        Value::List(_) => "List",
        Value::Arguments(_) => "Arguments",
        Value::Host(super::super::host::Handle::Rows(_)) => "JDBCResult",
        Value::ScriptException(_) | Value::ApiException(..) => "Error",
        Value::RichField(_) | Value::TextField(_) => "TextFld",
        Value::Xml(_) | Value::HashedData(_) => "SynchronousOLEobject",
        Value::Mail(handle) => match handle.name() {
            "Mail" => "Mail",
            "Message" => MESSAGE_INSTANCE,
            // A received letter is a host object without a KS constructor.
            _ => return None,
        },
        _ => return None,
    })
}
pub(super) fn object_member(key: &str) -> bool {
    matches!(key, "constructor" | "prototype" | "valueOf" | "toString")
}
fn builtin(base: &Value, key: &str) -> bool {
    if matches!(key, "prototype" | "constructor" | "valueOf") {
        return true;
    }
    match base {
        Value::Mail(handle) => handle.contains(key),
        Value::OleArray(_) => key.parse::<u32>().is_ok(),
        Value::String(_) => key == "length",
        Value::Date(_) => super::super::date::method(key),
        Value::Array(_) | Value::Arguments(_) => key == "length" || key.parse::<usize>().is_ok(),
        Value::Number(_) | Value::Scalar(_) if kind(base) == Some("number") => true,
        Value::Document(..) | Value::EditDocument(_) | Value::TempDocument(_) => {
            document_instance::builtin(key)
        }
        _ => false,
    }
}
pub(super) fn receiver(value: &Value) -> bool {
    matches!(
        value,
        Value::String(_)
            | Value::Number(_)
            | Value::Bool(_)
            | Value::Scalar(_)
            | Value::Date(_)
            | Value::ReadStream(_)
            | Value::TextStream(_)
            | Value::RichStream(_)
            | Value::File(_)
            | Value::LogFile(_)
            | Value::HttpOutput
    ) || name(value).is_some()
}
