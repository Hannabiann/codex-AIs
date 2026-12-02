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
    ReadOnly,
}
#[derive(Clone)]
enum Stored {
    Null,
    Bool(bool),
    Number(Number),
    Decimal(decimal::Decimal),
    Text(Arc<str>),
    Object(Id, Kind),
    Function(Id),
    Native(String),
    Signal(Arc<super::super::signal::Signal>),
    Date(Arc<Mutex<super::super::date::Date>>),
    Xml(xml_ole::Handle),
    HashedData(hashed_data::Handle),
    FilePath(Arc<super::super::shared_cell::Cell<String>>),
    Sql(super::super::host::Handle),
    ScriptMutex(Arc<super::super::mutex::NamedMutex>),
    WriteFile(Arc<file_access::WriteFile>),
    Database(u32, Option<super::super::database::ScopeHandle>),
    Volume(u32, super::super::database::Volume, Option<super::super::database::ScopeHandle>),
    Document(u32, u32, Id, Option<super::super::database::ScopeHandle>),
    Field(Arc<document_fields::Field>, Option<super::super::database::ScopeHandle>),
    Draft(SharedDraft),
    WritableField(Arc<()>, Arc<()>, SharedDraft, usize),
    Temporary(Id, Arc<super::super::shared_cell::Cell<TempState>>),
    TextBuffer(u8, Arc<super::super::shared_cell::Cell<String>>),
    InputStream(Id, Arc<()>, Arc<super::super::shared_cell::Cell<StreamData>>),
    ReadFile(Id, std::path::PathBuf),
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
            Self::Object(id, _) | Self::Function(id) | Self::Document(_, _, id, _) | Self::Temporary(id, _) | Self::InputStream(id, _, _) | Self::ReadFile(id, _) | Self::RichText(id, _) => Some(*id),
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
    globals: HashMap<String, Option<Stored>>,
    deleted_globals: std::collections::HashSet<String>,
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
    scopes: HashMap<u32, std::sync::Weak<Mutex<super::super::database::SharedScope>>>,
    active_scopes: HashMap<u32, super::super::database::ScopeHandle>,
    objects: HashMap<Id, WeakObject>,
    functions: HashMap<Id, Weak<Function>>,
    function_ids: HashMap<usize, (Weak<Function>, Id)>,
    texts: HashMap<usize, (std::sync::Weak<str>, Weak<str>)>,
    exported_texts: HashMap<usize, (Weak<str>, Arc<str>)>,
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
    mirrors: RefCell<Mirrors>,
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
                | Value::Bool(_)
                | Value::Number(_)
                | Value::Decimal(_)
                | Value::String(_)
                | Value::Native(_)
                | Value::Signal(_)
                | Value::Date(_) => true,
                Value::Xml(_) | Value::HashedData(_) | Value::FilePath(_) | Value::Mutex(_) | Value::LogFile(_) => true,
                Value::TextField(_) | Value::TextStream(_) | Value::RichStream(_) | Value::StoredField(_) => true,
                Value::List(v) => local.scope(v.borrow().scope).is_ok(),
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
                Value::Host(h) => h.transferable(),
                Value::Object(object) | Value::Array(object) | Value::ReadOnlyObject(object) => {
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
    ) -> Result<(), Fault> {
        for (name, value) in values {
            if name == "this" || !self.portable(value) {
                continue;
            }
            let value = self.export(value)?;
            self.graph.lock()?.globals.insert(name.clone(), Some(value));
        }
        Ok(())
    }
    pub(super) fn global(self: &Rc<Self>, name: &str) -> Result<Option<Value>, Fault> {
        let value = {
            let mut a = self.graph.lock()?;
            if a.deleted_globals.contains(name) {return Ok(Some(Value::Null));}
            let value = a.globals.get(name).cloned().flatten();
            if let Some(value) = &value {
                a.pin_value(self.serial, value);
            }
            value
        };
        value.as_ref().map(|v| self.import(v)).transpose()
    }
    pub(super) fn set_global(self: &Rc<Self>, name: &str, value: &Value) -> Result<bool, Fault> {
        if !self.graph.lock()?.globals.contains_key(name) {
            return Ok(false);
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
        let mut a=self.graph.lock()?;
        if a.globals.remove(name).is_some(){a.deleted_globals.insert(name.into());}
        Ok(())
    }
    pub(super) fn new(graph: Arc<Graph>, root: &Object, directory: &Object) -> Rc<Self> {
        static LOCAL: AtomicU64 = AtomicU64::new(1);
        let local = Rc::new(Self {
            graph,
            serial: LOCAL.fetch_add(1, Ordering::Relaxed),
            root: Rc::downgrade(root),
            directory: Rc::downgrade(directory),
            mirrors: Default::default(),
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
            Value::Bool(v) => Stored::Bool(*v),
            Value::Number(v) => Stored::Number(*v),
            Value::Decimal(v) => Stored::Decimal(*v),
            Value::String(v) => {
                let key = Rc::as_ptr(v) as *const () as usize;
                let mut m = self.mirrors.borrow_mut();
                let text = if let Some((old, shared)) = m
                    .exported_texts
                    .get(&key)
                    .filter(|(old, _)| old.upgrade().is_some_and(|old| Rc::ptr_eq(&old, v)))
                {
                    let _ = old;
                    shared.clone()
                } else {
                    let shared: Arc<str> = Arc::from(v.as_ref());
                    m.exported_texts
                        .insert(key, (Rc::downgrade(v), shared.clone()));
                    shared
                };
                m.texts.insert(
                    Arc::as_ptr(&text) as *const () as usize,
                    (Arc::downgrade(&text), Rc::downgrade(v)),
                );
                Stored::Text(text)
            }
            Value::Object(o) => Stored::Object(self.export_object(o)?, Kind::Object),
            Value::Array(o) => Stored::Object(self.export_object(o)?, Kind::Array),
            Value::ReadOnlyObject(o) => Stored::Object(self.export_object(o)?, Kind::ReadOnly),
            Value::ReadStream(s) => Stored::InputStream(self.export_object(&s.properties)?,s.identity.clone(),s.core.clone()),
            Value::File(f) => Stored::ReadFile(self.export_object(&f.properties)?,f.path.clone()),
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
            Value::LogFile(v) => Stored::WriteFile(v.clone()),
            Value::Database(o) => {
                let scope = Runtime::db_scope(o)?;
                self.mirrors.borrow_mut().databases.insert(scope, Rc::downgrade(o));
                Stored::Database(scope, self.scope(scope)?)
            }
            Value::Volume(scope, v) => Stored::Volume(*scope, v.clone(), self.scope(*scope)?),
            Value::Document(oid, scope, properties) => Stored::Document(*oid, *scope, self.export_object(properties)?, self.scope(*scope)?),
            Value::StoredField(field) => Stored::Field(field.clone(), self.scope(field.scope)?),
            Value::EditDocument(d) => Stored::Draft(self.export_draft(d)?),
            Value::WritableField(f) => Stored::WritableField(f.identity.clone(), f.epoch.clone(), self.export_draft(&f.doc)?, f.index),
            Value::TempDocument(d) => Stored::Temporary(self.export_object(&d.properties)?, d.state.clone()),
            Value::TextField(s) => Stored::TextBuffer(0, s.clone()),
            Value::TextStream(s) => Stored::TextBuffer(1, s.clone()),
            Value::RichStream(s) => Stored::TextBuffer(2, s.clone()),
            Value::Host(v) if v.transferable() => Stored::Sql(v.clone()),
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
            Stored::Bool(v) => Value::Bool(*v),
            Stored::Number(v) => Value::Number(*v),
            Stored::Decimal(v) => Value::Decimal(*v),
            Stored::Native(v) => Value::Native(v.clone()),
            Stored::Signal(v) => Value::Signal(v.clone()),
            Stored::Xml(v) => Value::Xml(v.clone()),
            Stored::HashedData(v) => Value::HashedData(v.clone()),
            Stored::FilePath(v) => Value::FilePath(v.clone()),
            Stored::ScriptMutex(v) => Value::Mutex(v.clone()),
            Stored::WriteFile(v) => Value::LogFile(v.clone()),
            Stored::Database(scope, context) => {
                if let Some(context) = context { self.remember_scope(context)?; }
                let old = self.mirrors.borrow().databases.get(scope).and_then(Weak::upgrade);
                let o = old.unwrap_or_else(|| Rc::new(RefCell::new(HashMap::from([
                    ("\0scope".into(), Value::integer(*scope as i64)),
                ]))));
                self.mirrors.borrow_mut().databases.insert(*scope, Rc::downgrade(&o));
                Value::Database(o)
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
            Stored::InputStream(id,identity,core) => {
                let properties=self.object(*id)?;
                self.refresh(*id,&properties)?;
                Value::ReadStream(Rc::new(InputStream {properties,identity:identity.clone(),core:core.clone()}))
            }
            Stored::ReadFile(id,path) => {
                let properties=self.object(*id)?;
                self.refresh(*id,&properties)?;
                Value::File(Rc::new(file_access::ReadFile {properties,path:path.clone()}))
            }
            Stored::RichText(id,report) => {
                let parts=self.object(*id)?;
                self.refresh(*id,&parts)?;
                Value::RichField(Rc::new(RefCell::new(form_doc::RichText {shared:Some(parts),report:*report,..Default::default()})))
            }
            Stored::Sql(v) => Value::Host(v.clone()),
            Stored::List(v,context) => {
                if let Some(context)=context { self.remember_scope(context)?; }
                Value::List(Rc::new(super::super::shared_cell::LocalCell::from_shared(v.clone())))
            }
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
                let key = Arc::as_ptr(v) as *const () as usize;
                let mut m = self.mirrors.borrow_mut();
                let text = m.texts.get(&key).and_then(|(owner, text)| {
                    owner
                        .upgrade()
                        .filter(|owner| Arc::ptr_eq(owner, v))
                        .and_then(|_| text.upgrade())
                });
                let text = text.unwrap_or_else(|| Rc::from(v.as_ref()));
                m.texts
                    .insert(key, (Arc::downgrade(v), Rc::downgrade(&text)));
                m.exported_texts.insert(
                    Rc::as_ptr(&text) as *const () as usize,
                    (Rc::downgrade(&text), v.clone()),
                );
                Value::String(text)
            }
            Stored::Object(id, kind) => {
                let object = self.object(*id)?;
                self.refresh(*id, &object)?;
                match kind {
                    Kind::Object => Value::Object(object),
                    Kind::Array => Value::Array(object),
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
            .exported_texts
            .retain(|_, (s, _)| s.strong_count() > 0);
        self.mirrors
            .borrow_mut()
            .dates
            .retain(|_, (a, b)| a.strong_count() > 0 && b.strong_count() > 0);
        self.mirrors.borrow_mut().seen.clear();
        self.mirrors.borrow_mut().active_scopes.clear();
        self.mirrors.borrow_mut().scopes.retain(|_, s| s.strong_count() > 0);
        self.mirrors.borrow_mut().databases.retain(|_, s| s.strong_count() > 0);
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
    pub(super) fn begin(object: Option<&Object>, key: Option<String>) -> Result<Self, Fault> {
        let Some(object) = object else {
            return Ok(Self { link: None, key });
        };
        let Some((local, id)) = link(object) else {
            return Ok(Self { link: None, key });
        };
        let mut lock = super::super::mutex::NamedMutex::new(&format!(
            "codex-KS-object:{}:{id}",
            local.graph.serial
        ))?;
        lock.acquire(None)?;
        local.refresh(id, object)?;
        Ok(Self {
            link: Some((local, id, object.clone(), object.borrow().clone(), lock)),
            key,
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
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => {
            a.as_f64().to_bits() == b.as_f64().to_bits()
                && std::mem::discriminant(a) == std::mem::discriminant(b)
        }
        (Value::String(a), Value::String(b)) => Rc::ptr_eq(a, b),
        (Value::Object(a), Value::Object(b))
        | (Value::Array(a), Value::Array(b))
        | (Value::ReadOnlyObject(a), Value::ReadOnlyObject(b))
        | (Value::Database(a), Value::Database(b))
        | (Value::Application(a), Value::Application(b)) => Rc::ptr_eq(a, b),
        (Value::Function(a), Value::Function(b)) => Rc::ptr_eq(a, b),
        (Value::Native(a), Value::Native(b)) => a == b,
        (Value::Decimal(a), Value::Decimal(b)) => a == b,
        (Value::Signal(a), Value::Signal(b)) => Arc::ptr_eq(a, b),
        (Value::Date(a), Value::Date(b)) => Rc::ptr_eq(a, b),
        // Other unchanged host values are retained locally. Mutation receives
        // an explicit target key; they are never part of a directory update.
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imported_scope_survives_removal_by_another_request() {
        let mut owner=Runtime::new("/test");let globals=owner.share_startup(None).unwrap();
        let scope=Arc::new(Mutex::new(super::super::super::database::SharedScope {
            id:17,root:std::path::PathBuf::from("fixture"),revision:0,mounts:Vec::new(),
        }));
        let weak=Arc::downgrade(&scope);
        let local=owner.shared_graph.as_ref().unwrap().clone();local.remember_scope(&scope).unwrap();
        let list=Value::List(Rc::new(super::super::super::shared_cell::LocalCell::new(record_list::RecordList {
            scope:17,area:0,order:None,conditions:Vec::new(),query_all:false,ids:record_list::ListIds::new(Some(vec![1])),
        })));
        owner.assign_member(Value::Object(local.directory.upgrade().unwrap()),"list".into(),list).unwrap();
        drop(scope);
        let mut replica=Runtime::new("/test");replica.share_startup(Some(globals)).unwrap();
        replica.begin_request(&crate::server::RequestContext {target:"/test?graph".into(),..Default::default()}).unwrap();
        let replica_local=replica.shared_graph.as_ref().unwrap().clone();
        let held=replica.member(Value::Object(replica_local.directory.upgrade().unwrap()),"list".into()).unwrap();
        run(&mut owner,"delete Request.PathObject.list;",false).unwrap();
        assert!(matches!(held,Value::List(_)));
        assert!(replica_local.scope(17).unwrap().is_some());
        assert!(weak.upgrade().is_some());
        replica.end_request();
        assert!(weak.upgrade().is_none(),"request pins must not leak the temporary database");
    }
    #[test]
    fn retained_lists_and_css_keep_aliases_across_executors() {
        for compiled in [false,true] {
            let mut owner=Runtime::new("/test");
            let globals=owner.share_startup(None).unwrap();
            assert_eq!(run(&mut owner,r#"
                var p=Request.PathObject;p.l=new List(0);p.a=p.l;p.l.Add(30);p.l.Add(10);
                p.c=new CSSStyleSheet();p.ca=p.c;p.rules=p.c.cssRules;p.ralias=p.rules;p.r2=p.c.cssRules;
                p.c.insertRule('body { color: red; }',0);
                Output().PrintS(p.l===p.a,'/',p.l.NumDocByOrder(0),'/',p.c===p.ca,'/',p.rules===p.ralias,'/',p.rules===p.r2);
            "#,compiled).unwrap(),"True/10/True/True/False");
            std::thread::spawn(move || {
                let mut r=Runtime::new("/test");r.share_startup(Some(globals)).unwrap();
                assert_eq!(run(&mut r,r#"
                    var p=Request.PathObject;p.a.Add(20);p.l.Add(p.a);p.a.Delete(30);
                    p.ca.insertRule('p { color: blue; }',0);
                    Output().PrintS(p.l===p.a,'/',p.l.Size,'/',p.l.NumDocByOrder(1),'/',p.c===p.ca,'/',p.rules===p.ralias,'/',p.rules===p.r2,'/',p.rules.item(0).cssText);
                "#,compiled).unwrap(),"True/2/20/True/True/False/p {color: blue;}");
            }).join().unwrap();
            assert_eq!(run(&mut owner,r#"
                var p=Request.PathObject;Output().PrintS(p.l.Size,'/',p.rules.length,'/',p.rules.item(1).cssText);
                p.l.Delete(p.a);p.ca.deleteRule(0);Output().PrintS('/',p.l.Size,'/',p.rules.length);
            "#,compiled).unwrap(),"2/2/body {color: red;}/0/1");
        }
    }
    #[test]
    fn shared_list_concurrent_add_delete_do_not_lose_updates() {
        let mut owner=Runtime::new("/test");let globals=owner.share_startup(None).unwrap();
        run(&mut owner,"Request.PathObject.l=new List(0);",true).unwrap();
        let threads:Vec<_>=(0..4).map(|worker|{
            let globals=globals.clone();
            std::thread::spawn(move || {
                let mut r=Runtime::new("/test");r.share_startup(Some(globals)).unwrap();
                for i in 0..100 {
                    let n=worker*100+i+1;
                    run(&mut r,&format!("var l=Request.PathObject.l;l.Add({n});"),true).unwrap();
                    if n%2==0 {run(&mut r,&format!("Request.PathObject.l.Delete({n});"),true).unwrap();}
                }
            })
        }).collect();
        for thread in threads {thread.join().unwrap();}
        assert_eq!(run(&mut owner,"var l=Request.PathObject.l;Output().PrintS(l.Size,'/',l.NumDocByOrder(0),'/',l.NumDocByOrder(199));",true).unwrap(),"200/1/399");
    }
    #[test]
    fn list_css_native_errors_and_method_properties() {
        for compiled in [false,true] {
            let mut r=Runtime::new("/test");
            assert_eq!(run(&mut r,r#"
                var l=new List(0);l.Add(30);l.Add(10);l.isReverse=true;
                Output().PrintS(l.isReverse,'/',l.NumDocByOrder(0),'/',typeof l.Add);
                try{l.isReverse=1;}catch(e){Output().PrintS('/',e.Code);}
                l.Delete(l);Output().PrintS('/',l.Size);
                var c=new CSSStyleSheet();Output().PrintS('/',typeof c.insertRule);
                var o={method:c.insertRule};try{o.method('x {}');}catch(e){Output().PrintS('/',e.Code);}
                try{c.insertRule('bad');}catch(e){Output().PrintS('/',e.Code);}
                try{c.cssRules.item(0);}catch(e){Output().PrintS('/',e.Code,'/',e.errText);}
            "#,compiled).unwrap(),"False/10/undefined/7002/0/undefined/7010/812/609/Index out of range");
        }
    }
    #[test]
    fn retained_streams_and_rich_tables_share_changes_between_threads() {
        for compiled in [false, true] {
            let mut owner = runtime();
            let globals = owner.share_startup(None).unwrap();
            run(&mut owner, r#"
                var p=Request.PathObject;p.doc=new Document();p.doc.Area=7341;
                p.rt=p.doc.NewField(3,null,4);p.alias=p.rt;
                p.part=p.rt.InsertText();p.part.Text.PrintS('first');
                p.table=p.rt.InsertTable();p.rows=p.table.Rows;
                p.cell=p.rows.Add(2)[0];p.cell.InsertText().Text.PrintS('cell');
            "#, compiled).unwrap();
            std::thread::spawn(move || {
                let mut r=runtime();r.share_startup(Some(globals)).unwrap();
                assert_eq!(run(&mut r,"var p=Request.PathObject;Output().PrintS(p.rt===p.alias,'/',p.rt.TextLength(),'/',p.rows.length);p.part.Text.PrintS(' second');p.rows.Add(2);p.cell.InsertText().Text.PrintS(' tail');",compiled).unwrap(),"True/9/1");
            }).join().unwrap();
            assert_eq!(run(&mut owner,"var p=Request.PathObject;Output().PrintS(p.rt===p.alias,'/',p.rt.TextLength(),'/',p.rows.length,'/',p.cell.length);",compiled).unwrap(),"True/21/2/2");
        }
    }
    #[test]
    fn rich_part_can_refer_to_the_shared_container_during_append() {
        let mut r=Runtime::new("/test");r.share_startup(None).unwrap();
        let rich=Rc::new(RefCell::new(form_doc::RichText::default()));
        let directory=r.shared_graph.as_ref().unwrap().directory.upgrade().unwrap();
        r.assign_member(Value::Object(directory),"rich".into(),Value::RichField(rich.clone())).unwrap();
        let part=Rc::new(RefCell::new(HashMap::from([("parent".into(),Value::RichField(rich.clone()))])));
        form_doc::RichText::push(&rich,part).unwrap();
        assert_eq!(rich.borrow().len().unwrap(),1);
    }
    #[test]
    fn startup_nested_stream_and_report_values_are_shared() {
        for compiled in [false,true] {
            let mut owner=runtime();
            let source="var doc=new Document();doc.Area=7341;var startup={rich:doc.NewField(3,null,4)};startup.part=startup.rich.InsertText();startup.part.Text.PrintS('one');";
            let ast=if compiled {crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()}else{parser::parse(source).unwrap()};
            owner.render(&ast).unwrap();
            let globals=owner.share_startup(None).unwrap();
            std::thread::spawn(move || {
                let mut r=runtime();r.share_startup(Some(globals)).unwrap();
                assert_eq!(run(&mut r,"Output().PrintS(startup.rich.TextLength());startup.part.Text.PrintS('two');",compiled).unwrap(),"3");
            }).join().unwrap();
            assert_eq!(run(&mut owner,"Output().PrintS(startup.rich.TextLength());",compiled).unwrap(),"6");
        }
    }
    #[test]
    fn retained_input_stream_keeps_cursor_escape_and_identity() {
        for compiled in [false,true] {
            let mut owner=Runtime::new("/test");let globals=owner.share_startup(None).unwrap();
            let directory=owner.shared_graph.as_ref().unwrap().directory.upgrade().unwrap();
            let s=InputStream::value(b"abcdef");
            owner.assign_member(Value::Object(directory),"s".into(),s).unwrap();
            assert_eq!(run(&mut owner,"var p=Request.PathObject;p.alias=p.s;p.s.Escape='marker';Output().PrintS(p.s.read(2));",compiled).unwrap(),"ab");
            std::thread::spawn(move || {
                let mut r=Runtime::new("/test");r.share_startup(Some(globals)).unwrap();
                assert_eq!(run(&mut r,"var p=Request.PathObject;Output().PrintS(p.s===p.alias,'/',p.s.Escape,'/',p.s.read(2));p.s.Escape='changed';",compiled).unwrap(),"True/marker/cd");
            }).join().unwrap();
            assert_eq!(run(&mut owner,"var p=Request.PathObject;Output().PrintS(p.s.Escape,'/',p.s.read(2));",compiled).unwrap(),"changed/ef");
        }
    }
    #[test]
    fn simultaneous_opposite_stream_copies_use_one_lock_order() {
        let Value::ReadStream(a)=InputStream::value(b"a") else {unreachable!()};
        let Value::ReadStream(b)=InputStream::value(b"b") else {unreachable!()};
        let barrier=Arc::new(std::sync::Barrier::new(2));
        let workers:Vec<_>=[(a.core.clone(),b.core.clone()),(b.core.clone(),a.core.clone())].into_iter().map(|(source,target)| {
            let barrier=barrier.clone();std::thread::spawn(move || {
                let Value::ReadStream(source)=InputStream::from_core(source) else {unreachable!()};
                let Value::ReadStream(target)=InputStream::from_core(target) else {unreachable!()};
                for _ in 0..100 {
                    barrier.wait();InputStream::copy_to(&source,&target).unwrap();
                }
            })
        }).collect();
        for worker in workers {worker.join().unwrap();}
        assert!(InputStream::copy_to(&a,&a).is_err());
    }
    #[test]
    fn readable_file_cursor_is_retained_by_other_workers() {
        let path=std::env::temp_dir().join(format!("codex-shared-read-{}",std::process::id()));
        let mut f=std::fs::OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
        std::io::Write::write_all(&mut f,b"one\r\ntwo\r\n").unwrap();drop(f);
        let mut owner=Runtime::new("/test");let globals=owner.share_startup(None).unwrap();
        let directory=owner.shared_graph.as_ref().unwrap().directory.upgrade().unwrap();
        owner.assign_member(Value::Object(directory),"f".into(),Value::File(file_access::ReadFile::new(path.clone()))).unwrap();
        assert_eq!(run(&mut owner,"Request.PathObject.alias=Request.PathObject.f;Output().PrintS(Request.PathObject.f.readLine());",false).unwrap(),"one");
        std::thread::spawn(move || {
            let mut r=Runtime::new("/test");r.share_startup(Some(globals)).unwrap();
            assert_eq!(run(&mut r,"var p=Request.PathObject;Output().PrintS(p.f===p.alias,'/',p.alias.readLine());p.f.reset();",true).unwrap(),"True/two");
        }).join().unwrap();
        assert_eq!(run(&mut owner,"Output().PrintS(Request.PathObject.f.read(3));",true).unwrap(),"one");
        std::fs::remove_file(path).unwrap();
    }
        struct Reader;
        impl super::super::super::database::DatabaseHost for Reader {
            fn create(&mut self)->Result<u32,String>{unreachable!()}
            fn open(&mut self,_:u32,_:&str,_:&[bool])->Result<super::super::super::database::Volume,OpenError>{unreachable!()}
            fn remove(&mut self,_:u32,_:u32)->Result<(),String>{unreachable!()}
            fn volumes(&self,_:u32)->Result<Vec<super::super::super::database::Volume>,String>{Ok(vec![])}
            fn attribute(&self,_:u32,_:u32,_:&str)->Result<u16,String>{unreachable!()}
            fn query(&self,_:u32,_:&str)->Result<Vec<u32>,String>{unreachable!()}
            fn read(&self,_:u32,_:u32)->Result<Option<crate::db::fields::Record>,String>{Ok(None)}
            fn schema(&self,_:u32)->Result<crate::db::schema::Schema,String>{Ok(schema())}
        }
        fn schema()->crate::db::schema::Schema {
            crate::db::schema::Schema {areas:[(7341,crate::db::schema::Area {id:7341,flags:0,name:"Documents".into(),fields:[
                (1,crate::db::schema::Field {id:1,kind:2,flags:0,reference:0,name:"Name".into()}),
                (3,crate::db::schema::Field {id:3,kind:4,flags:0,reference:0,name:"Text".into()}),
            ].into()})].into()}
        }
        fn runtime()->Runtime<'static> {
            Runtime::new("/test").with_database_host(Reader)
        }
    #[test]
    fn temporary_documents_share_scalar_fields_and_properties_between_threads() {
        for compiled in [false,true] {
            let mut owner=runtime();let globals=owner.share_startup(None).unwrap();
            run(&mut owner,"var p=Request.PathObject;p.t=new Document();p.ta=p.t;p.t.Area=7341;p.f=p.t.NewField(1,'one');p.fa=p.f;p.t.self=p.t;p.t.note='first';",compiled).unwrap();
            std::thread::spawn(move || {
                let mut r=runtime();r.share_startup(Some(globals)).unwrap();
                assert_eq!(run(&mut r,"var p=Request.PathObject;Output().PrintS(p.t===p.ta,'/',p.f===p.fa,'/',p.t.self===p.t,'/',p.t.Attr(1),'/',p.t.note);p.f.Value='two';p.t.NewField(1,p.f);p.t.note='second';",compiled).unwrap(),"True/True/True/one/first");
            }).join().unwrap();
            assert_eq!(run(&mut owner,"var p=Request.PathObject;Output().PrintS(p.t.Attr(1),'/',p.f,'/',p.fa,'/',p.t.note,'/',p.t===p.ta);",compiled).unwrap(),"two/two/two/second/True");
        }
    }
    #[test]
    fn stored_document_handles_and_fields_keep_identity_across_threads() {
        fn runtime() -> Runtime<'static> {
            Runtime::new("/test").with_schema(&crate::db::schema::Schema { areas: [
                (7341, crate::db::schema::Area { id: 7341, flags: 0, name: "Documents".into(), fields: [
                    (1, crate::db::schema::Field { id: 1, kind: 2, flags: 0, reference: 0, name: "Name".into() }),
                ].into() }),
            ].into() }).with_documents(|oid| {
                assert_eq!(oid, 17);
                Ok(Some(crate::db::fields::Record { area: 7341, flags: 0, fields: vec![
                    crate::db::fields::Field { id: 1, wire_type: 2,
                        value: crate::db::fields::Value::String(b"one".to_vec()) },
                ].into() }))
            })
        }
        for compiled in [false, true] {
            let mut owner = runtime();
            let globals = owner.share_startup(None).unwrap();
            run(&mut owner, "var p=Request.PathObject;p.doc=new Document(17);p.docAlias=p.doc;p.doc.self=p.doc;p.doc.note='first';p.field=p.doc.Attr(1);p.fieldAlias=p.field;", compiled).unwrap();
            std::thread::spawn(move || {
                let mut replica = runtime();
                replica.share_startup(Some(globals)).unwrap();
                assert_eq!(run(&mut replica, "var p=Request.PathObject;Output().PrintS(p.doc===p.docAlias,'/',p.doc.self===p.doc,'/',p.doc.NumDoc,'/',p.doc.Attr(1),'/',p.doc.note,'/',p.field===p.fieldAlias,'/',p.field);p.doc.note='second';delete p.doc.self;", compiled).unwrap(), "True/True/17/one/first/True/one");
            }).join().unwrap();
            assert_eq!(run(&mut owner, "var p=Request.PathObject;Output().PrintS(p.doc.note,'/',typeof p.doc.self,'/',p.field,'/',p.doc===p.docAlias);", compiled).unwrap(), "second/undefined/one/True");
        }
    }
    #[test]
    fn host_handles_keep_state_and_aliases_across_real_threads() {
        for compiled in [false, true] {
            let mut owner = Runtime::new("/test").with_query(|_| Ok(vec![17, 23, 41]));
            let globals = owner.share_startup(None).unwrap();
            run(&mut owner, r#"
                var p=Request.PathObject;
                p.conn=DriverManager.getConnection();p.st=p.conn.prepareStatement('SELECT OID FROM "fixture"');
                p.st.execute();p.rows=p.st.getResultSet();p.alias=p.rows;
                p.path=new FilePath('one/two.txt');p.pathAlias=p.path;
                p.xml=new OLEobject('Msxml2.DOMDocument.6.0');p.xmlAlias=p.xml;p.xml.loadXML('<a/>');
                p.hash=new SynchronousOLEobject('CAdESCOM.HashedData');p.hashAlias=p.hash;p.hash.Algorithm=101;p.hash.Hash('abc');
                p.mutex=new Mutex();p.mutexAlias=p.mutex;
            "#, compiled).unwrap();
            std::thread::spawn(move || {
                let mut r=Runtime::new("/test").with_query(|_| Ok(vec![17,23,41]));
                r.share_startup(Some(globals)).unwrap();
                assert_eq!(run(&mut r, r#"
                    var p=Request.PathObject;Output().PrintS(p.rows===p.alias,'/',p.alias.next(),'/',p.rows.getInt(1),';');
                    p.st.execute();var other=p.st.getResultSet();Output().PrintS(other.next(),'/',p.rows.next(),'/',p.alias.getInt(1),';');
                    Output().PrintS(p.path===p.pathAlias,'/',p.path.GetName(),';');p.pathAlias.ChangeName('three.txt');
                    Output().PrintS(p.xml===p.xmlAlias,'/',p.xml.xml,';');p.xmlAlias.loadXML('<b/>');
                    Output().PrintS(p.hash===p.hashAlias,'/',p.hash.Value,';');
                    Output().PrintS(p.mutex===p.mutexAlias,'/',p.mutex.TryLock(0));p.mutex.UnLock();
                "#, compiled).unwrap(), "True/True/17;True/True/23;True/two.txt;True/<a/>\r\n;True/B28D48D33F6715C3DC4E9C2B574D26D07FD172FAF00361C29C3B9083546909E0;True/True");
            }).join().unwrap();
            assert_eq!(run(&mut owner,"var p=Request.PathObject;Output().PrintS(p.rows.getInt(1),'/',p.path.GetName(),'/',p.xml.xml);",compiled).unwrap(),"23/three.txt/<b/>\r\n");
        }
    }
    fn run(r: &mut Runtime<'_>, source: &str, compiled: bool) -> Result<String, String> {
        r.begin_request(&crate::server::RequestContext {
            target: "/test?graph".into(),
            ..Default::default()
        })?;
        let ast = if compiled {
            crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
        } else {
            parser::parse(source).unwrap()
        };
        let result = r.render(&ast);
        r.end_request();
        result
    }
    #[test]
    fn graph_keeps_aliases_cycles_methods_and_request_isolation() {
        for compiled in [false, true] {
            let mut owner = Runtime::new("/test");
            let globals = owner.share_startup(None).unwrap();
            let mut replica = Runtime::new("/test");
            replica.share_startup(Some(globals)).unwrap();
            run(&mut owner, "var p=Request.PathObject;p.obj={n:1,a:[3,1,2]};p.obj.self=p.obj;p.obj.alias=p.obj.a;p.obj.text='word';p.obj.other=p.obj.text;p.obj.f=function(x){return this.n+x;};", compiled).unwrap();
            let read = "var p=Request.PathObject;Output().PrintS(p.obj.n,'/',p.obj.a.join(','),'/',p.obj.self===p.obj,'/',p.obj.alias===p.obj.a,'/',p.obj.text===p.obj.other,'/',this.obj==null,'/',p.obj.f(40));";
            for r in [&mut replica, &mut owner] {
                assert_eq!(
                    run(r, read, compiled).unwrap(),
                    "1/3,1,2/True/True/True/True/41"
                );
            }
            run(
                &mut replica,
                "Request.PathObject.obj.a.sort();Request.PathObject.obj.n=2;",
                compiled,
            )
            .unwrap();
            assert_eq!(
                run(&mut owner, read, compiled).unwrap(),
                "2/1,2,3/True/True/True/True/42"
            );
            run(
                &mut replica,
                "var p=Request.PathObject;p.obj.a={n:29};delete p.obj.n;",
                compiled,
            )
            .unwrap();
            assert_eq!(run(&mut owner,"var p=Request.PathObject;Output().PrintS(p.obj.a.n,'/',p.obj.alias.join(','),'/',p.obj.n==null);",compiled).unwrap(),"29/1,2,3/True");
        }
    }
    #[test]
    fn retained_method_updates_one_graph_from_multiple_threads() {
        let mut owner = Runtime::new("/test");
        let globals = owner.share_startup(None).unwrap();
        run(&mut owner,"synchronized function add(){Request.PathObject.obj.n++;Request.PathObject.obj.a.push(1);}Request.PathObject.obj={n:0,a:[],add:add};",true).unwrap();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let globals = globals.clone();
                std::thread::spawn(move || {
                    let mut r = Runtime::new("/test");
                    r.share_startup(Some(globals)).unwrap();
                    for _ in 0..10 {
                        run(
                            &mut r,
                            "for(var i=0;i<10;i++)Request.PathObject.obj.add();",
                            true,
                        )
                        .unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(
            run(
                &mut owner,
                "Output().PrintS(Request.PathObject.obj.n,'/',Request.PathObject.obj.a.length);",
                true
            )
            .unwrap(),
            "400/400"
        );
    }
    #[test]
    fn shared_dates_keep_identity_and_mutations_without_stale_mirrors() {
        for compiled in [false, true] {
            let mut owner = Runtime::new("/test");
            let globals = owner.share_startup(None).unwrap();
            run(
                &mut owner,
                "var p=Request.PathObject;p.date=new Date(2026,0,2);p.alias=p.date;",
                compiled,
            )
            .unwrap();
            let shared = std::thread::spawn(move || {
                let mut r = Runtime::new("/test");
                r.share_startup(Some(globals)).unwrap();
                assert_eq!(run(&mut r,"var p=Request.PathObject;Output().PrintS(p.date===p.alias,'/',p.date==p.date,'/',p.date.getDate());p.date.setDate(p.date.getDate()+1);",compiled).unwrap(),"True/True/2");
            });
            shared.join().unwrap();
            assert_eq!(run(&mut owner,"var p=Request.PathObject;Output().PrintS(p.date===p.alias,'/',p.alias.getDate());",compiled).unwrap(),"True/3");
        }
    }
    #[test]
    fn replaced_cycles_are_collected_and_failed_exports_are_not_published() {
        let mut r = Runtime::new("/test");
        r.share_startup(None).unwrap();
        for _ in 0..100 {
            run(
                &mut r,
                "var o={a:[]};o.self=o;Request.PathObject.obj=o;",
                true,
            )
            .unwrap();
        }
        r.end_request();
        assert!(
            r.shared_graph
                .as_ref()
                .unwrap()
                .graph
                .lock()
                .unwrap()
                .nodes
                .len()
                <= 3
        );
        r.begin_request(&crate::server::RequestContext {
            target: "/test?graph".into(),
            ..Default::default()
        })
        .unwrap();
        let object = Rc::new(RefCell::new(HashMap::from([(
            "bad".into(),
            Value::HttpOutput,
        )])));
        let directory = r
            .shared_graph
            .as_ref()
            .unwrap()
            .directory
            .upgrade()
            .unwrap();
        assert!(r
            .assign_member(
                Value::Object(directory.clone()),
                "retry".into(),
                Value::Object(object.clone())
            )
            .is_err());
        assert!(!directory.borrow().contains_key("retry"));
        assert!(link(&object).is_none());
        object.borrow_mut().insert("bad".into(), Value::integer(42));
        r.assign_member(
            Value::Object(directory),
            "retry".into(),
            Value::Object(object),
        )
        .unwrap();
        r.end_request();
        assert_eq!(
            run(
                &mut r,
                "Output().PrintS(Request.PathObject.retry.bad);",
                true
            )
            .unwrap(),
            "42"
        );
    }
    #[test]
    fn collection_does_not_reclaim_another_requests_retained_graph() {
        let mut owner = Runtime::new("/graph-collection-test");
        let globals = owner.share_startup(None).unwrap();
        run(&mut owner, "Request.PathObject.obj={n:17,a:[17]};", false).unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let ready = barrier.clone();
        let reader_globals = globals.clone();
        let reader = std::thread::spawn(move || {
            let mut r = Runtime::new("/graph-collection-test");
            r.share_startup(Some(reader_globals)).unwrap();
            for _ in 0..100 {
                r.begin_request(&crate::server::RequestContext {
                    target: "/test?graph".into(),
                    ..Default::default()
                })
                .unwrap();
                r.render(&parser::parse("var retained=Request.PathObject.obj;").unwrap())
                    .unwrap();
                ready.wait();
                ready.wait();
                assert_eq!(
                    r.render(
                        &parser::parse("Output().PrintS(retained.n,'/',retained.a[0]);").unwrap()
                    )
                    .unwrap(),
                    "17/17"
                );
                r.end_request();
                ready.wait();
            }
        });
        for _ in 0..100 {
            barrier.wait();
            run(&mut owner, "Request.PathObject.obj={n:17,a:[17]};", false).unwrap();
            barrier.wait();
            barrier.wait();
        }
        reader.join().unwrap();
        owner.end_request();
        assert!(owner.shared_graph.as_ref().unwrap().graph.lock().unwrap().nodes.len() <= 3);
    }
    #[test]
    fn native_nested_bindings_and_missing_reads_are_preserved() {
        for compiled in [false, true] {
            let mut r = Runtime::new("/test");
            let globals = r.share_startup(None).unwrap();
            let mut other = Runtime::new("/test");
            other.share_startup(Some(globals)).unwrap();
            run(&mut r,"function factory(){var n=10;function next(){return ++n;}return next;}Request.PathObject.obj={n:1,next:factory()};",compiled).unwrap();
            assert_eq!(run(&mut other,"try{Output().PrintS(Request.PathObject.obj.next());}catch(e){Output().PrintS('E',e.Code);}Output().PrintS('/',Request.PathObject.obj.n);",compiled).unwrap(),"E7002/1", "compiled={compiled}");
            assert_eq!(run(&mut r,"function make(){var v=10;return function(){return ++v;};}var item={v:50,go:make()};try{Output().PrintS(item.go());}catch(e){Output().PrintS('E',e.Code);}Output().PrintS('/',item.v);",compiled).unwrap(),"E7002/50");
            assert_eq!(run(&mut r,"function outer(){var local=2;function inner(){return local;}Output().PrintS(inner(),'/',inner.local,';');return inner;}var fn=outer();Output().PrintS(fn(),'/',fn.local);",compiled).unwrap(),"/;/");
            assert_eq!(run(&mut r,"function outside(){var local=2;function inside(){local=7;Output().PrintS(local,'/');}inside();Output().PrintS(local,';');return inside;}var f=outside();f();",compiled).unwrap(),"7/2;7/");
            assert_eq!(
                run(
                    &mut r,
                    "var a={};Output().PrintS('missing' in a,'/',a.missing,'/','missing' in a);",
                    compiled
                )
                .unwrap(),
                "False//False"
            );
            assert_eq!(run(&mut r,"var a=12;function f(){a++;this.a=91;Output().PrintS(a,'/',this.a,';');}f();Output().PrintS(a,'/',this.a);",compiled).unwrap(),"91/91;13/91");
        }
    }
}
