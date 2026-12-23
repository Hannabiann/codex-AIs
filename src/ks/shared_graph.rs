//! Mutable KS object graph shared by the executors of one virtual directory.
//! The arena contains only Send values. Thread-local mirrors preserve Rc
//! identity without transporting Rc or RefCell across threads. SQL cursors and
//! other supported host handles own synchronized state and transferable scopes.
use super::*;
use std::rc::Weak;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};
type Id = u64;
type WeakObject = Weak<RefCell<HashMap<String, Value>>>;

#[derive(Clone, Copy, Debug)]
enum Kind {
    Object,
    Array,
    OleArray,
    ReadOnly,
}
#[derive(Clone)]
enum Stored {
    ObjectOrder(Arc<object_slots::Order>),
    Null,
    ApiException(u32, String),
    ScriptException(String),
    Bool(bool),
    Number(Number),
    Scalar(Arc<boxed_scalar::Scalar>),
    Decimal(decimal::LongDouble),
    Text(Arc<super::super::shared_cell::Cell<String>>),
    Object(Id, Kind),
    Function(Id),
    Native(String),
    Signal(Arc<super::super::signal::Signal>),
    Date(Arc<Mutex<super::super::date::Date>>),
    Xml(xml_ole::Handle),
    HashedData(hashed_data::Handle),
    FilePath(Arc<super::super::shared_cell::Cell<String>>),
    Sql(super::super::host::Handle, Option<(Arc<()>,Id)>),
    ScriptMutex(Arc<super::super::mutex::NamedMutex>),
    RegistryKey(Arc<registry_host::Key>),
    RegistryValue(Arc<crate::db::registry::Entry>),
    RegistryMethod(u32, String),
    Definition(Arc<schema_view::View>),
    WriteFile(Arc<file_access::WriteFile>),
    Database(u32, Option<super::super::database::ScopeHandle>, Option<Arc<()>>),
    Volume(u32, super::super::database::Volume, Option<super::super::database::ScopeHandle>),
    Document(u32, u32, Id, Option<super::super::database::ScopeHandle>),
    Field(Arc<document_fields::Field>, Option<super::super::database::ScopeHandle>),
    RecordImage(Arc<crate::db::fields::Record>),
    Draft(SharedDraft),
    WritableField(Arc<()>, Arc<()>, SharedDraft, usize),
    Temporary(Id, Arc<super::super::shared_cell::Cell<TempState>>),
    TextBuffer(u8, Arc<super::super::shared_cell::Cell<String>>),
    InputStream(Id, Arc<()>, Arc<super::super::shared_cell::Cell<StreamData>>, Option<Arc<super::super::shared_cell::Cell<TextCursor>>>),
    ReadFile(Id, std::path::PathBuf, String),
    RichText(Id, bool),
    List(Arc<super::super::shared_cell::Cell<record_list::RecordList>>, Option<super::super::database::ScopeHandle>),
    Css(Arc<super::super::shared_cell::Cell<Vec<String>>>),
    CssRules(Arc<()>, Arc<super::super::shared_cell::Cell<Vec<String>>>),
}
#[derive(Clone)]
struct SharedDraft {
    properties: Id,
    state: Arc<super::super::shared_cell::Cell<document_write::DraftState>>,
    context: Option<super::super::database::ScopeHandle>,
}
impl Stored {
    fn object_id(&self)->Option<Id> {
        match self {
            Self::Object(id, _) | Self::Function(id) | Self::Document(_, _, id, _) | Self::Temporary(id, _) | Self::InputStream(id, _, _, _) | Self::ReadFile(id, ..) | Self::RichText(id, _) => Some(*id),
            Self::Sql(_,Some((_,id))) => Some(*id),
            Self::Draft(d) | Self::WritableField(_, _, d, _) => Some(d.properties),
            _ => None,
        }
    }
}
#[derive(Clone)]
struct Code {
    params: Vec<String>,
    body: Arc<Vec<Stmt>>,
    name: Option<String>,
    properties: Id,
    environments: Vec<Id>,
    local_assignments: bool,
}
#[derive(Clone)]
enum Node {
    Map(HashMap<String, Stored>),
    Code(Code),
}
#[derive(Default)]
struct Arena {
    next: Id,
    nodes: HashMap<Id, Node>,
    directory: HashMap<String, Option<Stored>>,
    // Only KS changes to host objects, not request-local Application.Paths,
    // credentials or the HTTP connection. Late executors rebuild their own
    // host wrappers, then attach these properties to the same object graph.
    startup: [HashMap<String, Option<Stored>>; 2],
    globals: HashMap<String, Option<Stored>>,
    deleted_globals: std::collections::HashSet<String>,
    // A POST may delegate a limited exchange permission to one queue object.
    // Keep this capability out of enumerable and serializable KS properties.
    exchange_grants: HashMap<Id, (&'static str, i64, i64)>,
    revisions: HashMap<Id, u64>,
    pins: HashMap<u64, std::collections::HashSet<Id>>,
}
impl Arena {
    fn changed(&mut self, id: Id) {
        *self.revisions.entry(id).or_default() += 1;
    }
    fn pin_value(&mut self, serial: u64, value: &Stored) {
        if let Some(id) = value.object_id() {
            self.pins.entry(serial).or_default().insert(id);
        }
    }
    fn collect(&mut self) {
        fn references(value: &Stored, pending: &mut Vec<Id>) {
            if let Some(id) = value.object_id() { pending.push(id); }
        }
        let mut pending: Vec<_> = self
            .pins
            .values()
            .flat_map(|ids| ids.iter().copied())
            .collect();
        for value in self.directory.values().flatten() {
            references(value, &mut pending);
        }
        for value in self.startup.iter().flat_map(|m| m.values()).flatten() {
            references(value, &mut pending);
        }
        for value in self.globals.values().flatten() {
            references(value, &mut pending);
        }
        let mut live = std::collections::HashSet::new();
        while let Some(id) = pending.pop() {
            if !live.insert(id) {
                continue;
            }
            match self.nodes.get(&id) {
                Some(Node::Map(map)) => {
                    for value in map.values() {
                        references(value, &mut pending);
                    }
                }
                Some(Node::Code(code)) => {
                    pending.push(code.properties);
                    pending.extend(&code.environments);
                }
                None => {}
            }
        }
        self.nodes.retain(|id, _| live.contains(id));
        self.exchange_grants.retain(|id, _| live.contains(id));
        self.revisions.retain(|id, _| *id == 0 || live.contains(id));
    }
}
pub(crate) struct Graph {
    serial: u64,
    arena: Mutex<Arena>,
}
impl Default for Graph {
    fn default() -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        Self {
            serial: SERIAL.fetch_add(1, Ordering::Relaxed),
            arena: Default::default(),
        }
    }
}
impl Graph {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Arena>, Fault> {
        self.arena
            .lock()
            .map_err(|_| "KS shared object graph poisoned".into())
    }
    fn allocate(&self, serial: u64) -> Result<Id, Fault> {
        let mut a = self.lock()?;
        a.next = a
            .next
            .checked_add(1)
            .ok_or("KS shared object identity overflow")?;
        let id = a.next;
        a.nodes.insert(id, Node::Map(HashMap::new()));
        a.revisions.insert(id, 1);
        a.pins.entry(serial).or_default().insert(id);
        Ok(id)
    }
}
#[derive(Default)]
struct Mirrors {
    databases: HashMap<u32, WeakObject>,
    // One scope has a canonical DataBase and may have many independently
    // observable wrappers (Application.DataBase, Document.Base).
    wrappers: HashMap<usize, (WeakObject, Arc<()>)>,
    wrapper_ids: HashMap<usize, WeakObject>,
    scopes: HashMap<u32, std::sync::Weak<Mutex<super::super::database::SharedScope>>>,
    active_scopes: HashMap<u32, super::super::database::ScopeHandle>,
    objects: HashMap<Id, WeakObject>,
    functions: HashMap<Id, Weak<Function>>,
    function_ids: HashMap<usize, (Weak<Function>, Id)>,
    texts: HashMap<usize, (std::sync::Weak<super::super::shared_cell::Cell<String>>, Weak<super::super::shared_cell::LocalCell<String>>)>,
    dates: HashMap<
        usize,
        (
            std::sync::Weak<Mutex<super::super::date::Date>>,
            Weak<super::super::date::Cell>,
        ),
    >,
    loading: std::collections::HashSet<Id>,
    directory_undo: HashMap<String, Option<Value>>,
    seen: HashMap<Id, u64>,
    exporting: Option<Vec<Id>>,
}
pub(super) struct Local {
    graph: Arc<Graph>,
    serial: u64,
    root: WeakObject,
    directory: WeakObject,
    sql_properties: Rc<sql_properties::Results>,
    mirrors: RefCell<Mirrors>,
    // An authenticated settings form owns a private view until the DB4
    // transaction succeeds. Ordinary requests continue to use the live arena.
    edit: RefCell<Option<Box<SettingsView>>>,
}

#[derive(Default)]
struct SettingsView {
    keys: std::collections::HashSet<String>,
    globals: HashMap<String, Option<Value>>,
    read_text: HashMap<String, Value>,
    strings: DetachedText,
}
#[derive(Default)]
pub(super) struct DetachedText(Vec<(super::super::ks_string::Text, super::super::ks_string::Text)>);
impl DetachedText {
    pub(super) fn detach(&mut self, value: &mut Value) {
        let Value::String(text) = value else { return; };
        // VirtualText.read(String) can overwrite a string by reference
        // without any property assignment. Keep aliases together locally.
        if let Some((_, copy)) = self.0.iter().find(|(old, _)| old.same(text)) {
            *text = copy.clone();
        } else {
            let copy = super::super::ks_string::Text::from(text.to_string());
            self.0.push((text.clone(), copy.clone()));
            *text = copy;
        }
    }
}
pub(super) struct Publication {
    graph: Arc<Graph>,
    directory: HashMap<String, Option<Stored>>,
    globals: HashMap<String, Option<Option<Stored>>>,
}
impl Publication {
    pub(super) fn publish(self) {
        // Conversion is finished before committing config.db4. Publication
        // only swaps the staged entries and preserves unrelated queue jobs.
        let mut arena = self.graph.arena.lock().unwrap_or_else(|e| e.into_inner());
        if !self.directory.is_empty() {
            arena.directory.extend(self.directory);
            arena.changed(0);
        }
        for (key, update) in self.globals {
            match update {
                Some(value) => {
                    arena.deleted_globals.remove(&key);
                    arena.globals.insert(key, value);
                }
                None => {
                    arena.globals.remove(&key);
                    arena.deleted_globals.insert(key);
                }
            }
        }
    }
}
#[derive(Clone)]
struct Link {
    object: WeakObject,
    local: Weak<Local>,
    id: Id,
}
thread_local! {
    static LINKS: RefCell<HashMap<usize, Link>> = RefCell::new(HashMap::new());
}
fn link(object: &Object) -> Option<(Rc<Local>, Id)> {
    LINKS.with(|links| {
        let links = links.borrow();
        let l = links.get(&(Rc::as_ptr(object) as usize))?;
        if !l.object.upgrade().is_some_and(|v| Rc::ptr_eq(&v, object)) {
            return None;
        }
        Some((l.local.upgrade()?, l.id))
    })
}
impl Local {
    pub(super) fn remember_database(&self, id: u32, object: &Object) {
        self.mirrors.borrow_mut().databases.insert(id, Rc::downgrade(object));
    }
    pub(super) fn known_database(&self, id: u32) -> Option<Object> {
        self.mirrors.borrow().databases.get(&id).and_then(Weak::upgrade)
    }
    fn export_draft(self:&Rc<Self>, d:&document_write::Edit)->Result<SharedDraft,Fault> {
        let state=d.export()?;
        let scope=state.borrow().scope;
        Ok(SharedDraft {properties:self.export_object(&d.properties)?, state, context:self.scope(scope)?})
    }
    fn import_draft(self:&Rc<Self>, d:&SharedDraft)->Result<document_write::Edit,Fault> {
        if let Some(context)=&d.context {self.remember_scope(context)?;}
        let properties=self.object(d.properties)?;
        self.refresh(d.properties,&properties)?;
        Ok(document_write::DraftCell::import(properties,d.state.clone()))
    }
    pub(super) fn remember_scope(&self, scope: &super::super::database::ScopeHandle) -> Result<(), Fault> {
        let id = scope.lock().map_err(|_| "DataBase mount table poisoned")?.id;
        let mut mirrors=self.mirrors.borrow_mut();
        mirrors.scopes.insert(id, Arc::downgrade(scope));
        // A second request may remove the last shared property after this
        // request has imported its handle, but before its first DB operation.
        mirrors.active_scopes.insert(id, scope.clone());
        Ok(())
    }
    pub(super) fn known_scope(&self, id: u32) -> Option<super::super::database::ScopeHandle> {
        self.mirrors.borrow().scopes.get(&id).and_then(std::sync::Weak::upgrade)
    }
    fn scope(&self, id: u32) -> Result<Option<super::super::database::ScopeHandle>, Fault> {
        if id == 0 { return Ok(None); }
        self.mirrors.borrow().scopes.get(&id).and_then(std::sync::Weak::upgrade)
            .map(Some).ok_or_else(|| "DataBase context cannot be retained across KS executors".into())
    }
    // Bootstrap host contexts contain database cursors and request resources.
    // Their bindings remain local until those handle types have a transferable
    // representation. Preflight the entire graph before registering any node.
    fn portable(&self, value: &Value) -> bool {
        fn visit(
            local: &Local,
            value: &Value,
            seen: &mut std::collections::HashSet<usize>,
        ) -> bool {
            match value {
                Value::Null
                | Value::ApiException(..)
                | Value::ScriptException(_)
                | Value::Bool(_)
                | Value::Number(_)
                | Value::Scalar(_)
                | Value::ObjectOrder(_)
                | Value::Definition(_)
                | Value::Decimal(_)
                | Value::String(_)
                | Value::Native(_)
                | Value::Signal(_)
                | Value::Date(_) => true,
                // Key IDs belong to the common config.db4, not to a Runtime.
                // Each executor resolves them through its current registry view.
                Value::RegistryKey(_) | Value::RegistryValue(_) | Value::RegistryMethod(_, _) => true,
                Value::Xml(_) | Value::HashedData(_) | Value::FilePath(_) | Value::Mutex(_) | Value::LogFile(_) => true,
                Value::TextField(_) | Value::TextStream(_) | Value::RichStream(_) | Value::StoredField(_) => true,
                Value::List(v) => local.scope(v.borrow().scope).is_ok(),
                Value::Volume(id, _) => local.scope(*id).is_ok(),
                Value::Database(object) => Runtime::db_scope(object).is_ok_and(|id|
                    local.scope(id).is_ok() && local.known_database(id).is_some()
                        && object.borrow().keys().all(|k| matches!(k.as_str(), "\0scope" | "Struct"))),
                Value::Css(_) | Value::CssRules(_, _) => true,
                Value::ReadStream(s) => visit(local, &Value::Object(s.properties.clone()), seen),
                Value::File(f) => visit(local, &Value::Object(f.properties.clone()), seen),
                Value::TempDocument(d) => visit(local, &Value::Object(d.properties.clone()), seen),
                Value::Document(_, _, p) => visit(local, &Value::Object(p.clone()), seen),
                Value::EditDocument(d) => visit(local, &Value::Object(d.properties.clone()), seen),
                Value::WritableField(f) => visit(local, &Value::Object(f.doc.properties.clone()), seen),
                Value::RichField(f) => {
                    if !seen.insert(Rc::as_ptr(f) as usize) { return true; }
                    f.borrow().local_parts().iter().all(|p| visit(local, &Value::Object(p.clone()), seen))
                }
                Value::Host(h) => h.transferable() && local.sql_properties.find(h)
                    .is_none_or(|fields| visit(local, &Value::Object(fields), seen)),
                Value::Object(object) | Value::Array(object) | Value::OleArray(object) | Value::ReadOnlyObject(object) => {
                    if let Some((owner, _)) = link(object) {
                        return Arc::ptr_eq(&owner.graph, &local.graph);
                    }
                    if local
                        .directory
                        .upgrade()
                        .is_some_and(|d| Rc::ptr_eq(&d, object))
                    {
                        return true;
                    }
                    if !seen.insert(Rc::as_ptr(object) as usize) {
                        return true;
                    }
                    object.borrow().values().all(|v| visit(local, v, seen))
                }
                Value::Function(f) => {
                    if f.activation_args.is_some() {
                        return false;
                    }
                    if !seen.insert(Rc::as_ptr(f) as usize) {
                        return true;
                    }
                    visit(local, &Value::Object(f.properties.clone()), seen)
                        && f.env.iter().all(|o| {
                            local
                                .root
                                .upgrade()
                                .is_some_and(|root| Rc::ptr_eq(&root, o))
                                || visit(local, &Value::Object(o.clone()), seen)
                        })
                }
                _ => false,
            }
        }
        visit(self, value, &mut Default::default())
    }
    pub(super) fn seed_globals(
        self: &Rc<Self>,
        values: &HashMap<String, Value>,
    ) -> Result<bool, Fault> {
        let mut complete = true;
        for (name, value) in values {
            if name == "this" || (name == "Application" && matches!(value, Value::Application(_))) {
                continue;
            }
            if !self.portable(value) {
                complete = false;
                continue;
            }
            let value = self.export(value)?;
            self.graph.lock()?.globals.insert(name.clone(), Some(value));
        }
        Ok(complete)
    }
    pub(super) fn seed_host_properties(
        self: &Rc<Self>,
        defaults: &shared_state::Defaults,
        hosts: &[Object; 2],
    ) -> Result<bool, Fault> {
        let mut changes = [HashMap::new(), HashMap::new()];
        for (index, host) in hosts.iter().enumerate() {
            let (previous, fields) = &defaults.0[index];
            if !Rc::ptr_eq(previous, host) { return Ok(false); }
            let current = host.borrow();
            for (key, value) in current.iter() {
                if fields.get(key).is_some_and(|old| identical(old, value)) { continue; }
                if !self.portable(value) { return Ok(false); }
                changes[index].insert(key.clone(), Some(value.clone()));
            }
            for key in fields.keys().filter(|k| !current.contains_key(*k)) {
                changes[index].insert(key.clone(), None);
            }
        }
        let mut properties = [HashMap::new(), HashMap::new()];
        for (values, target) in changes.into_iter().zip(&mut properties) {
            for (key, v) in values {
                target.insert(key, v.as_ref().map(|v| self.export(v)).transpose()?);
            }
        }
        self.graph.lock()?.startup = properties;
        Ok(true)
    }
    pub(super) fn attach_startup(self: &Rc<Self>, root: &Object, hosts: &[Object; 2]) -> Result<(), Fault> {
        // Never hold the arena mutex while importing a value. Its closures
        // can resolve aliases recursively, including references to this.
        let (names, properties) = {
            let a = self.graph.lock()?;
            (a.globals.keys().cloned().collect::<Vec<_>>(), a.startup.clone())
        };
        for name in names {
            if let Some(v) = self.global(&name)? {
                root.borrow_mut().insert(name, v);
            }
        }
        for (host, values) in hosts.iter().zip(properties) {
            for (key, value) in values {
                if let Some(value) = value {
                    let v = self.import(&value)?;
                    host.borrow_mut().insert(key, v);
                } else {
                    host.borrow_mut().remove(&key);
                }
            }
        }
        Ok(())
    }
    pub(super) fn begin_settings(&self, strings: DetachedText) {
        *self.edit.borrow_mut() = Some(Box::new(SettingsView { strings, ..Default::default() }));
    }
    pub(super) fn cancel_settings(&self) {
        self.edit.borrow_mut().take();
    }
    pub(super) fn prepare_publication(self: &Rc<Self>, before: &HashMap<String, Value>) -> Result<Publication, Fault> {
        let mut view = self.edit.borrow_mut().take().ok_or("Missing settings view")?;
        let directory = self.directory.upgrade().ok_or("KS directory disposed")?;
        let values = directory.borrow().clone();
        // Include changes made by read(String), not just explicit assignments.
        for (key, old) in before {
            if let (Value::String(a), Some(Value::String(b))) = (old, values.get(key)) {
                if a.to_string() != b.to_string() { view.keys.insert(key.clone()); }
            }
        }
        let mut changed = HashMap::new();
        for key in view.keys {
            let item = values.get(&key).map(|value| self.export(value)).transpose()?;
            changed.insert(key, item);
        }
        let mut globals = HashMap::new();
        for (key, value) in view.read_text {
            if let Value::String(text) = &value {
                if view.strings.0.iter().any(|(a,b)| b.same(text) && a.to_string() != text.to_string()) {
                    view.globals.entry(key).or_insert(Some(value));
                }
            }
        }
        for (key, value) in view.globals {
            let stored = match value {
                Some(value) if self.portable(&value) => Some(Some(self.export(&value)?)),
                Some(_) => Some(None),
                None => None,
            };
            globals.insert(key, stored);
        }
        Ok(Publication { graph: self.graph.clone(), directory: changed, globals })
    }
    pub(super) fn global(self: &Rc<Self>, name: &str) -> Result<Option<Value>, Fault> {
        if let Some(edit) = self.edit.borrow().as_ref() {
            if let Some(value) = edit.globals.get(name) {
                return Ok(Some(value.clone().unwrap_or(Value::Null)));
            }
            if let Some(value) = edit.read_text.get(name) {
                return Ok(Some(value.clone()));
            }
        }
        let value = {
            let mut a = self.graph.lock()?;
            if a.deleted_globals.contains(name) {return Ok(Some(Value::Null));}
            let value = a.globals.get(name).cloned().flatten();
            if let Some(value) = &value {
                a.pin_value(self.serial, value);
            }
            value
        };
        let mut value = value.as_ref().map(|v| self.import(v)).transpose()?;
        if let (Some(view), Some(v @ Value::String(_))) = (self.edit.borrow_mut().as_mut(), &mut value) {
            view.strings.detach(v);
            view.read_text.insert(name.into(), v.clone());
        }
        Ok(value)
    }
    pub(super) fn set_global(self: &Rc<Self>, name: &str, value: &Value) -> Result<bool, Fault> {
        if !self.graph.lock()?.globals.contains_key(name) {
            return Ok(false);
        }
        if let Some(edit) = self.edit.borrow_mut().as_mut() {
            edit.globals.insert(name.into(), Some(value.clone()));
            return Ok(true);
        }
        let value = if self.portable(value) {
            Some(self.export(value)?)
        } else {
            None
        };
        let mut a=self.graph.lock()?;
        if !a.globals.contains_key(name){return Ok(false);}
        a.globals.insert(name.into(), value);
        Ok(true)
    }
    pub(super) fn delete_global(&self,name:&str)->Result<(),Fault> {
        if let Some(edit) = self.edit.borrow_mut().as_mut() {
            if self.graph.lock()?.globals.contains_key(name) {
                edit.globals.insert(name.into(), None);
            }
            return Ok(());
        }
        let mut a=self.graph.lock()?;
        if a.globals.remove(name).is_some(){a.deleted_globals.insert(name.into());}
        Ok(())
    }
    pub(super) fn new(graph: Arc<Graph>, root: &Object, directory: &Object, sql_properties: Rc<sql_properties::Results>) -> Rc<Self> {
        static LOCAL: AtomicU64 = AtomicU64::new(1);
        let local = Rc::new(Self {
            graph,
            serial: LOCAL.fetch_add(1, Ordering::Relaxed),
            root: Rc::downgrade(root),
            directory: Rc::downgrade(directory),
            sql_properties,
            mirrors: Default::default(),
            edit: Default::default(),
        });
        local.register(0, directory);
        local
    }
    fn register(self: &Rc<Self>, id: Id, object: &Object) {
        self.mirrors
            .borrow_mut()
            .objects
            .insert(id, Rc::downgrade(object));
        self.mirrors.borrow_mut().seen.remove(&id);
        if let Ok(mut a) = self.graph.lock() {
            a.pins.entry(self.serial).or_default().insert(id);
        }
        LINKS.with(|links| {
            links.borrow_mut().insert(
                Rc::as_ptr(object) as usize,
                Link {
                    object: Rc::downgrade(object),
                    local: Rc::downgrade(self),
                    id,
                },
            );
        });
    }
    fn object(self: &Rc<Self>, id: Id) -> Result<Object, Fault> {
        if let Some(object) = self
            .mirrors
            .borrow()
            .objects
            .get(&id)
            .and_then(Weak::upgrade)
        {
            return Ok(object);
        }
        if id == 0 {
            return self
                .directory
                .upgrade()
                .ok_or_else(|| "KS directory disposed".into());
        }
        let object = Rc::new(RefCell::new(HashMap::new()));
        self.register(id, &object);
        Ok(object)
    }
    fn export_object(self: &Rc<Self>, object: &Object) -> Result<Id, Fault> {
        if let Some((owner, id)) = link(object) {
            if Arc::ptr_eq(&owner.graph, &self.graph) {
                return Ok(id);
            }
            return Err("KS object belongs to another virtual directory".into());
        }
        let id = self.graph.allocate(self.serial)?;
        if let Some(created) = &mut self.mirrors.borrow_mut().exporting {
            created.push(id);
        }
        self.register(id, object);
        let map = object.borrow().clone();
        let values = self.export_map(&map)?;
        self.graph.lock()?.nodes.insert(id, Node::Map(values));
        Ok(id)
    }
    fn export_map(
        self: &Rc<Self>,
        map: &HashMap<String, Value>,
    ) -> Result<HashMap<String, Stored>, Fault> {
        map.iter()
            .map(|(key, value)| Ok((key.clone(), self.export(value)?)))
            .collect()
    }
    fn export(self: &Rc<Self>, value: &Value) -> Result<Stored, Fault> {
        Ok(match value {
            Value::Null => Stored::Null,
            Value::ApiException(code, message) => Stored::ApiException(*code, message.clone()),
            Value::ScriptException(message) => Stored::ScriptException(message.clone()),
            Value::Bool(v) => Stored::Bool(*v),
            Value::Number(v) => Stored::Number(*v),
            Value::Scalar(v) => Stored::Scalar(v.clone()),
            Value::ObjectOrder(o) => Stored::ObjectOrder(o.clone()),
            Value::Decimal(v) => Stored::Decimal(*v),
            Value::String(v) => {
                let text = v.share();
                self.mirrors.borrow_mut().texts.insert(
                    Arc::as_ptr(&text) as usize,
                    (Arc::downgrade(&text), Rc::downgrade(&v.0)),
                );
                Stored::Text(text)
            }
            Value::Object(o) => Stored::Object(self.export_object(o)?, Kind::Object),
            Value::Array(o) => Stored::Object(self.export_object(o)?, Kind::Array),
            Value::OleArray(o) => Stored::Object(self.export_object(o)?, Kind::OleArray),
            Value::ReadOnlyObject(o) => Stored::Object(self.export_object(o)?, Kind::ReadOnly),
            Value::ReadStream(s) => Stored::InputStream(self.export_object(&s.properties)?,s.identity.clone(),s.core.clone(),s.text_cursor.clone()),
            Value::File(f) => Stored::ReadFile(self.export_object(&f.properties)?, f.path.clone(), f.name.clone()),
            Value::RichField(f) => {
                let (parts,report)={let mut f=f.borrow_mut();(f.share(),f.report)};
                Stored::RichText(self.export_object(&parts)?,report)
            }
            Value::Native(v) => Stored::Native(v.clone()),
            Value::List(v) => {
                let scope=v.borrow().scope;
                Stored::List(v.share(), self.scope(scope)?)
            }
            Value::Css(v) => Stored::Css(v.share()),
            Value::CssRules(identity,v) => Stored::CssRules(identity.clone(),v.share()),
            Value::Signal(v) => Stored::Signal(v.clone()),
            Value::Xml(v) => Stored::Xml(v.clone()),
            Value::HashedData(v) => Stored::HashedData(v.clone()),
            Value::FilePath(v) => Stored::FilePath(v.clone()),
            Value::Mutex(v) => Stored::ScriptMutex(v.clone()),
            Value::RegistryKey(v) => Stored::RegistryKey(v.clone()),
            Value::RegistryValue(v) => Stored::RegistryValue(v.clone()),
            Value::RegistryMethod(id, method) => Stored::RegistryMethod(*id, method.clone()),
            Value::Definition(v) => Stored::Definition(v.clone()),
            Value::LogFile(v) => Stored::WriteFile(v.clone()),
            Value::Database(o) => {
                let scope = Runtime::db_scope(o)?;
                let alias = if self.known_database(scope).is_some_and(|base| !Rc::ptr_eq(&base, o)) {
                    let key = Rc::as_ptr(o) as usize;
                    let mut mirrors = self.mirrors.borrow_mut();
                    let id = mirrors.wrappers.get(&key)
                        .filter(|(obj, _)| obj.upgrade().is_some_and(|obj| Rc::ptr_eq(&obj, o)))
                        .map(|(_, id)| id.clone()).unwrap_or_else(|| Arc::new(()));
                    mirrors.wrappers.insert(key, (Rc::downgrade(o), id.clone()));
                    mirrors.wrapper_ids.insert(Arc::as_ptr(&id) as usize, Rc::downgrade(o));
                    Some(id)
                } else {
                    self.remember_database(scope, o);
                    None
                };
                Stored::Database(scope, self.scope(scope)?, alias)
            }
            Value::Volume(scope, v) => Stored::Volume(*scope, v.clone(), self.scope(*scope)?),
            Value::Document(oid, scope, properties) => Stored::Document(*oid, *scope, self.export_object(properties)?, self.scope(*scope)?),
            Value::RecordImage(image) => Stored::RecordImage(image.clone()),
            Value::StoredField(field) => Stored::Field(field.clone(), self.scope(field.scope)?),
            Value::EditDocument(d) => Stored::Draft(self.export_draft(d)?),
            Value::WritableField(f) => Stored::WritableField(f.identity.clone(), f.epoch.clone(), self.export_draft(&f.doc)?, f.index),
            Value::TempDocument(d) => Stored::Temporary(self.export_object(&d.properties)?, d.state.clone()),
            Value::TextField(s) => Stored::TextBuffer(0, s.clone()),
            Value::TextStream(s) => Stored::TextBuffer(1, s.clone()),
            Value::RichStream(s) => Stored::TextBuffer(2, s.clone()),
            Value::Host(v) if v.transferable() => {
                let fields = if let Some(owner) = v.result_owner() {
                    let props = self.sql_properties.for_owner(&owner);
                    Some((owner,self.export_object(&props)?))
                } else { None };
                Stored::Sql(v.clone(),fields)
            }
            Value::Date(v) => {
                self.mirrors.borrow_mut().dates.insert(
                    Arc::as_ptr(&v.shared) as usize,
                    (Arc::downgrade(&v.shared), Rc::downgrade(v)),
                );
                Stored::Date(v.shared.clone())
            }
            Value::Function(f) => {
                let key = Rc::as_ptr(f) as usize;
                let old = self
                    .mirrors
                    .borrow()
                    .function_ids
                    .get(&key)
                    .and_then(|(old, id)| {
                        old.upgrade().filter(|old| Rc::ptr_eq(old, f)).map(|_| *id)
                    });
                if let Some(id) = old {
                    return Ok(Stored::Function(id));
                }
                if f.activation_args.is_some() {
                    return Err("KS invocation handle cannot be retained in shared state".into());
                }
                let id = self.graph.allocate(self.serial)?;
                if let Some(created) = &mut self.mirrors.borrow_mut().exporting {
                    created.push(id);
                }
                self.graph
                    .lock()?
                    .pins
                    .entry(self.serial)
                    .or_default()
                    .insert(id);
                self.mirrors
                    .borrow_mut()
                    .function_ids
                    .insert(key, (Rc::downgrade(f), id));
                self.mirrors
                    .borrow_mut()
                    .functions
                    .insert(id, Rc::downgrade(f));
                let root = self.root.upgrade().ok_or("KS root disposed")?;
                let environments = f
                    .env
                    .iter()
                    .filter(|o| !Rc::ptr_eq(o, &root))
                    .map(|o| self.export_object(o))
                    .collect::<Result<Vec<_>, _>>()?;
                let code = Code {
                    params: f.params.as_ref().clone(),
                    body: f.body.clone(),
                    name: f.name.clone(),
                    properties: self.export_object(&f.properties)?,
                    environments,
                    local_assignments: f.local_assignments,
                };
                self.graph.lock()?.nodes.insert(id, Node::Code(code));
                Stored::Function(id)
            }
            _ => return Err("This host handle cannot yet be retained across KS executors".into()),
        })
    }
    fn import(self: &Rc<Self>, value: &Stored) -> Result<Value, Fault> {
        Ok(match value {
            Stored::Null => Value::Null,
            Stored::ApiException(code, message) => Value::ApiException(*code, message.clone()),
            Stored::ScriptException(message) => Value::ScriptException(message.clone()),
            Stored::Bool(v) => Value::Bool(*v),
            Stored::Number(v) => Value::Number(*v),
            Stored::Scalar(v) => Value::Scalar(v.clone()),
            Stored::ObjectOrder(o) => Value::ObjectOrder(o.clone()),
            Stored::Decimal(v) => Value::Decimal(*v),
            Stored::Native(v) => Value::Native(v.clone()),
            Stored::Signal(v) => Value::Signal(v.clone()),
            Stored::Xml(v) => Value::Xml(v.clone()),
            Stored::HashedData(v) => Value::HashedData(v.clone()),
            Stored::FilePath(v) => Value::FilePath(v.clone()),
            Stored::ScriptMutex(v) => Value::Mutex(v.clone()),
            Stored::Definition(v) => Value::Definition(v.clone()),
            Stored::WriteFile(v) => Value::LogFile(v.clone()),
            Stored::Database(scope, context, alias) => {
                if let Some(context) = context { self.remember_scope(context)?; }
                let o = self.known_database(*scope).unwrap_or_else(|| {
                    let Value::Database(o) = Runtime::database(None, *scope) else { unreachable!() };
                    self.remember_database(*scope, &o);
                    o
                });
                if let Some(id) = alias {
                    let key = Arc::as_ptr(id) as usize;
                    let mut mirrors = self.mirrors.borrow_mut();
                    let alias = mirrors.wrapper_ids.get(&key).and_then(Weak::upgrade)
                        .unwrap_or_else(|| Rc::new(RefCell::new(o.borrow().clone())));
                    mirrors.wrapper_ids.insert(key, Rc::downgrade(&alias));
                    mirrors.wrappers.insert(Rc::as_ptr(&alias) as usize, (Rc::downgrade(&alias), id.clone()));
                    Value::Database(alias)
                } else {
                    Value::Database(o)
                }
            }
            Stored::Volume(scope, v, context) => {
                if let Some(context) = context { self.remember_scope(context)?; }
                Value::Volume(*scope, v.clone())
            }
            Stored::Document(oid, scope, id, context) => {
                if let Some(context) = context { self.remember_scope(context)?; }
                let properties = self.object(*id)?;
                self.refresh(*id, &properties)?;
                Value::Document(*oid, *scope, properties)
            }
            Stored::RecordImage(image) => Value::RecordImage(image.clone()),
            Stored::Field(field, context) => {
                if let Some(context) = context { self.remember_scope(context)?; }
                Value::StoredField(field.clone())
            }
            Stored::Draft(d) => Value::EditDocument(self.import_draft(d)?),
            Stored::WritableField(identity, epoch, d, index) => Value::WritableField(Rc::new(document_write::WritableField { identity:identity.clone(), epoch:epoch.clone(), doc:self.import_draft(d)?, index:*index })),
            Stored::Temporary(id, state) => {
                let properties=self.object(*id)?;
                self.refresh(*id,&properties)?;
                Value::TempDocument(Rc::new(TempDocument { properties,state:state.clone() }))
            }
            Stored::TextBuffer(kind, text) => match kind {
                0 => Value::TextField(text.clone()), 1 => Value::TextStream(text.clone()), _ => Value::RichStream(text.clone()),
            },
            Stored::InputStream(id,identity,core,text_cursor) => {
                let properties=self.object(*id)?;
                self.refresh(*id,&properties)?;
                Value::ReadStream(Rc::new(InputStream {properties,identity:identity.clone(),core:core.clone(),text_cursor:text_cursor.clone()}))
            }
            Stored::ReadFile(id,path,name) => {
                let properties=self.object(*id)?;
                self.refresh(*id,&properties)?;
                Value::File(Rc::new(file_access::ReadFile {properties,path:path.clone(),name:name.clone()}))
            }
            Stored::RichText(id,report) => {
                let parts=self.object(*id)?;
                self.refresh(*id,&parts)?;
                let attr = parts.borrow().get("\0attr").and_then(|v|v.number().ok()).unwrap_or(0.0) as u16;
                Value::RichField(Rc::new(RefCell::new(form_doc::RichText {attr,shared:Some(parts),report:*report,..Default::default()})))
            }
            Stored::Sql(v, fields) => {
                // A shared statement may have executed again. Its previous
                // cursor still owns the old properties, never the new result.
                if let Some((owner,id)) = fields {
                    if v.result_owner().is_some_and(|current| Arc::ptr_eq(owner, &current)) {
                        let props = self.object(*id)?;
                        self.sql_properties.attach(owner, props.clone());
                        self.refresh(*id, &props)?;
                    }
                }
                Value::Host(v.clone())
            }
            Stored::List(v,context) => {
                if let Some(context)=context { self.remember_scope(context)?; }
                Value::List(Rc::new(super::super::shared_cell::LocalCell::from_shared(v.clone())))
            }
            Stored::RegistryKey(v) => Value::RegistryKey(v.clone()),
            Stored::RegistryValue(v) => Value::RegistryValue(v.clone()),
            Stored::RegistryMethod(id, method) => Value::RegistryMethod(*id, method.clone()),
            Stored::Css(v) => Value::Css(Rc::new(super::super::shared_cell::LocalCell::from_shared(v.clone()))),
            Stored::CssRules(identity,v) => Value::CssRules(identity.clone(),Rc::new(super::super::shared_cell::LocalCell::from_shared(v.clone()))),
            Stored::Date(v) => {
                let key = Arc::as_ptr(v) as usize;
                let old = self
                    .mirrors
                    .borrow()
                    .dates
                    .get(&key)
                    .and_then(|(owner, cell)| {
                        owner
                            .upgrade()
                            .filter(|owner| Arc::ptr_eq(owner, v))
                            .and_then(|_| cell.upgrade())
                    });
                let cell =
                    old.unwrap_or_else(|| Rc::new(super::super::date::Cell { shared: v.clone() }));
                self.mirrors
                    .borrow_mut()
                    .dates
                    .insert(key, (Arc::downgrade(v), Rc::downgrade(&cell)));
                Value::Date(cell)
            }
            Stored::Text(v) => {
                let key = Arc::as_ptr(v) as usize;
                let mut m = self.mirrors.borrow_mut();
                let text = m.texts.get(&key).and_then(|(owner, text)| {
                    owner.upgrade().filter(|owner| Arc::ptr_eq(owner, v))
                        .and_then(|_| text.upgrade())
                }).map(super::super::ks_string::Text)
                    .unwrap_or_else(|| super::super::ks_string::Text::from_shared(v.clone()));
                m.texts.insert(key, (Arc::downgrade(v), Rc::downgrade(&text.0)));
                Value::String(text)
            }
            Stored::Object(id, kind) => {
                let object = self.object(*id)?;
                self.refresh(*id, &object)?;
                match kind {
                    Kind::Object => Value::Object(object),
                    Kind::Array => Value::Array(object),
                    Kind::OleArray => Value::OleArray(object),
                    Kind::ReadOnly => Value::ReadOnlyObject(object),
                }
            }
            Stored::Function(id) => {
                let cached = self
                    .mirrors
                    .borrow()
                    .functions
                    .get(id)
                    .and_then(Weak::upgrade);
                if let Some(f) = cached {
                    refresh(&f.properties)?;
                    for scope in f.env.iter().skip(1) {
                        refresh(scope)?;
                    }
                    return Ok(Value::Function(f));
                }
                let code = {
                    let mut a = self.graph.lock()?;
                    let Some(Node::Code(code)) = a.nodes.get(id).cloned() else {
                        return Err("KS shared function missing".into());
                    };
                    let pins = a.pins.entry(self.serial).or_default();
                    pins.insert(code.properties);
                    pins.extend(&code.environments);
                    code
                };
                let mut env = vec![self.root.upgrade().ok_or("KS root disposed")?];
                for id in &code.environments {
                    env.push(self.object(*id)?);
                }
                let properties = self.object(code.properties)?;
                let f = Rc::new(Function {
                    params: Rc::new(code.params),
                    body: code.body,
                    env: Rc::new(env),
                    name: code.name,
                    properties,
                    local_assignments: code.local_assignments,
                    activation_args: None,
                });
                self.mirrors
                    .borrow_mut()
                    .functions
                    .insert(*id, Rc::downgrade(&f));
                self.graph
                    .lock()?
                    .pins
                    .entry(self.serial)
                    .or_default()
                    .insert(*id);
                self.mirrors
                    .borrow_mut()
                    .function_ids
                    .insert(Rc::as_ptr(&f) as usize, (Rc::downgrade(&f), *id));
                self.refresh(code.properties, &f.properties)?;
                for (id, object) in code.environments.iter().zip(f.env.iter().skip(1)) {
                    self.refresh(*id, object)?;
                }
                Value::Function(f)
            }
        })
    }
    fn refresh(self: &Rc<Self>, id: Id, object: &Object) -> Result<(), Fault> {
        if id == 0 && self.edit.borrow().is_some() { return Ok(()); }
        let revision = self.graph.lock()?.revisions.get(&id).copied().unwrap_or(0);
        if self.mirrors.borrow().seen.get(&id) == Some(&revision) {
            return Ok(());
        }
        if !self.mirrors.borrow_mut().loading.insert(id) {
            return Ok(());
        }
        let result = (|| {
            if id == 0 {
                let changes = {
                    let mut a = self.graph.lock()?;
                    let changes = a.directory.clone();
                    for value in changes.values().flatten() {
                        a.pin_value(self.serial, value);
                    }
                    changes
                };
                for (key, value) in changes {
                    let value = value.as_ref().map(|v| self.import(v)).transpose()?;
                    let old = object.borrow().get(&key).cloned();
                    self.mirrors
                        .borrow_mut()
                        .directory_undo
                        .entry(key.clone())
                        .or_insert(old);
                    if let Some(value) = value {
                        object.borrow_mut().insert(key, value);
                    } else {
                        object.borrow_mut().remove(&key);
                    }
                }
            } else {
                let values = {
                    let mut a = self.graph.lock()?;
                    let Some(Node::Map(values)) = a.nodes.get(&id).cloned() else {
                        return Err("KS shared object missing".into());
                    };
                    for value in values.values() {
                        a.pin_value(self.serial, value);
                    }
                    values
                };
                let values = values
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), self.import(v)?)))
                    .collect::<Result<_, Fault>>()?;
                *object.borrow_mut() = values;
            }
            Ok(())
        })();
        self.mirrors.borrow_mut().loading.remove(&id);
        if result.is_ok() {
            self.mirrors.borrow_mut().seen.insert(id, revision);
        }
        result
    }
    pub(super) fn end_request(&self) {
        self.cancel_settings();
        if let Some(directory) = self.directory.upgrade() {
            for (key, value) in std::mem::take(&mut self.mirrors.borrow_mut().directory_undo) {
                if let Some(value) = value {
                    directory.borrow_mut().insert(key, value);
                } else {
                    directory.borrow_mut().remove(&key);
                }
            }
        }
        // Break mirror cycles. Live retained handles stay registered and are
        // populated from the arena on their next property access.
        for (id, object) in &self.mirrors.borrow().objects {
            if *id != 0 {
                if let Some(object) = object.upgrade() {
                    object.borrow_mut().clear();
                }
            }
        }
        self.mirrors
            .borrow_mut()
            .objects
            .retain(|id, object| *id == 0 || object.strong_count() > 0);
        self.mirrors
            .borrow_mut()
            .functions
            .retain(|_, f| f.strong_count() > 0);
        self.mirrors
            .borrow_mut()
            .function_ids
            .retain(|_, (f, _)| f.strong_count() > 0);
        self.mirrors
            .borrow_mut()
            .texts
            .retain(|_, (a, b)| a.strong_count() > 0 && b.strong_count() > 0);
        self.mirrors
            .borrow_mut()
            .dates
            .retain(|_, (a, b)| a.strong_count() > 0 && b.strong_count() > 0);
        self.mirrors.borrow_mut().seen.clear();
        self.mirrors.borrow_mut().active_scopes.clear();
        self.mirrors.borrow_mut().scopes.retain(|_, s| s.strong_count() > 0);
        self.mirrors.borrow_mut().databases.retain(|_, s| s.strong_count() > 0);
        self.mirrors.borrow_mut().wrappers.retain(|_, (o, _)| o.strong_count() > 0);
        self.mirrors.borrow_mut().wrapper_ids.retain(|_, o| o.strong_count() > 0);
        if let Ok(mut a) = self.graph.lock() {
            let m = self.mirrors.borrow();
            a.pins.insert(
                self.serial,
                m.objects
                    .keys()
                    .chain(m.functions.keys())
                    .copied()
                    .collect(),
            );
            a.collect();
        }
        LINKS.with(|links| {
            links
                .borrow_mut()
                .retain(|_, l| l.object.strong_count() > 0 && l.local.strong_count() > 0)
        });
    }
}
impl Drop for Local {
    fn drop(&mut self) {
        if let Ok(mut a) = self.graph.lock() {
            a.pins.remove(&self.serial);
            a.collect();
        }
    }
}
// Shared maps can be replaced at the same length by another executor. Local
// caches that depend on the contents must not treat a mirror as a local map.
pub(super) fn grant_exchange(job: &Object, mode: &'static str, id: i64, creator: i64) -> Result<(), Fault> {
    let (local, node) = link(job).ok_or("Queued job has no shared identity")?;
    local.graph.lock()?.exchange_grants.insert(node, (mode, id, creator));
    Ok(())
}

pub(super) fn take_exchange_grant(job: &Object) -> Result<Option<(&'static str, i64, i64)>, Fault> {
    let Some((local, node)) = link(job) else { return Ok(None); };
    let grant = local.graph.lock()?.exchange_grants.remove(&node);
    Ok(grant)
}

pub(super) fn is_shared(object: &Object) -> bool {
    link(object).is_some()
}
pub(super) fn refresh(object: &Object) -> Result<(), Fault> {
    if let Some((local, id)) = link(object) {
        local.refresh(id, object)?;
    }
    Ok(())
}
pub(super) struct Mutation {
    link: Option<(
        Rc<Local>,
        Id,
        Object,
        HashMap<String, Value>,
        super::super::mutex::NamedMutex,
    )>,
    key: Option<String>,
}
impl Mutation {
    pub(super) fn begin(object: Option<&Object>, key: Option<&str>) -> Result<Self, Fault> {
        let Some(object) = object else {
            return Ok(Self { link: None, key: None });
        };
        let Some((local, id)) = link(object) else {
            return Ok(Self { link: None, key: None });
        };
        if id == 0 {
            if let Some(edit) = local.edit.borrow_mut().as_mut() {
                if let Some(k) = key { edit.keys.insert(k.into()); }
                return Ok(Self { link: None, key: None });
            }
        }
        let lock = super::super::mutex::NamedMutex::new(&format!(
            "codex-KS-object:{}:{id}",
            local.graph.serial
        ))?;
        lock.acquire(None)?;
        local.refresh(id, object)?;
        Ok(Self {
            link: Some((local, id, object.clone(), object.borrow().clone(), lock)),
            // Ordinary locals need no owned key. Shared non-directory objects
            // publish their complete map; only the directory needs this key.
            key: if id == 0 { key.map(str::to_owned) } else { None },
        })
    }
    pub(super) fn finish<T>(self, result: Result<T, Fault>) -> Result<T, Fault> {
        if let Some((local, id, object, before, _lock)) = self.link {
            let after = object.borrow().clone();
            local.mirrors.borrow_mut().exporting = Some(Vec::new());
            let publish = (|| {
                if id == 0 {
                    let keys: std::collections::HashSet<_> = self.key.iter().collect();
                    let mut updates = Vec::new();
                    for key in keys {
                        // Host defaults are not copied into the shared graph.
                        let unchanged = match (before.get(key), after.get(key)) {
                            (Some(a), Some(b)) => identical(a, b),
                            (None, None) => true,
                            _ => false,
                        };
                        if unchanged {
                            continue;
                        }
                        updates.push((
                            key.clone(),
                            after.get(key).map(|v| local.export(v)).transpose()?,
                        ));
                        local
                            .mirrors
                            .borrow_mut()
                            .directory_undo
                            .entry(key.clone())
                            .or_insert_with(|| before.get(key).cloned());
                    }
                    let mut a = local.graph.lock()?;
                    a.directory.extend(updates);
                    a.changed(0);
                } else {
                    let values = local.export_map(&after)?;
                    let mut a = local.graph.lock()?;
                    a.nodes.insert(id, Node::Map(values));
                    a.changed(id);
                }
                Ok::<_, Fault>(())
            })();
            let created = local
                .mirrors
                .borrow_mut()
                .exporting
                .take()
                .unwrap_or_default();
            if let Err(error) = publish {
                let created: std::collections::HashSet<_> = created.into_iter().collect();
                {
                    let mut a = local.graph.lock()?;
                    a.nodes.retain(|id, _| !created.contains(id));
                    a.revisions.retain(|id, _| !created.contains(id));
                    if let Some(pins) = a.pins.get_mut(&local.serial) {
                        pins.retain(|id| !created.contains(id));
                    }
                }
                {
                    let mut m = local.mirrors.borrow_mut();
                    m.objects.retain(|id, _| !created.contains(id));
                    m.functions.retain(|id, _| !created.contains(id));
                    m.function_ids.retain(|_, (_, id)| !created.contains(id));
                    m.seen.retain(|id, _| !created.contains(id));
                }
                LINKS.with(|links| {
                    links.borrow_mut().retain(|_, l| {
                        !(created.contains(&l.id)
                            && l.local.upgrade().is_some_and(|x| Rc::ptr_eq(&x, &local)))
                    })
                });
                *object.borrow_mut() = before;
                return Err(error);
            }
        }
        result
    }
}
fn identical(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Scalar(a), Value::Scalar(b)) => Arc::ptr_eq(a,b),
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => {
            a.as_f64().to_bits() == b.as_f64().to_bits()
                && std::mem::discriminant(a) == std::mem::discriminant(b)
        }
        (Value::Definition(a), Value::Definition(b)) => Arc::ptr_eq(a, b),
        (Value::ObjectOrder(a), Value::ObjectOrder(b)) => Arc::ptr_eq(a,b),
        (Value::String(a), Value::String(b)) => a.same(b),
        (Value::Object(a), Value::Object(b))
        | (Value::Paths(a), Value::Paths(b))
        | (Value::Array(a), Value::Array(b))
        | (Value::OleArray(a), Value::OleArray(b))
        | (Value::ReadOnlyObject(a), Value::ReadOnlyObject(b))
        | (Value::Database(a), Value::Database(b))
        | (Value::Application(a), Value::Application(b)) => Rc::ptr_eq(a, b),
        (Value::Function(a), Value::Function(b)) => Rc::ptr_eq(a, b),
        (Value::Native(a), Value::Native(b)) => a == b,
        (Value::Unavailable(a), Value::Unavailable(b)) => a == b,
        (Value::Decimal(a), Value::Decimal(b)) => a == b,
        (Value::Signal(a), Value::Signal(b)) => Arc::ptr_eq(a, b),
        (Value::Date(a), Value::Date(b)) => Rc::ptr_eq(a, b),
        // Other unchanged host values are retained locally. Mutation receives
        // an explicit target key; they are never part of a directory update.
        _ => false,
    }
}
