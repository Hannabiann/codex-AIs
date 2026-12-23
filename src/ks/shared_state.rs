//! Startup bindings shared by the executors of a virtual directory.
//! Transferable values and supported host handles use the common object arena.
use super::*;
use std::sync::Arc;

// A computed KS subscript reserves a name, including on catalog descriptors.
// Descriptors for the same path can have different Rc identities on each
// executor. Share only the names, never request values or execution frames.
#[derive(Clone, Default)]
pub(crate) struct CatalogNames(Arc<std::sync::RwLock<Names>>);

#[derive(Default)]
struct Names {
    by_owner: HashMap<String, std::collections::HashSet<String>>,
    bytes: usize,
}
impl CatalogNames {
    fn owner(value: &Value) -> Option<String> {
        match value {
            Value::Object(o) | Value::ReadOnlyObject(o) =>
                o.borrow().get("\0catalog").map(Value::text),
            _ => None,
        }
    }

    pub(super) fn reserve(&self, owner: String, name: &str) -> Result<(), Fault> {
        let mut names = self.0.write().map_err(|_| "Catalog name table unavailable")?;
        let next = names.bytes.saturating_add(name.len() + 1);
        let set = names.by_owner.entry(owner).or_default();
        if set.contains(name) { return Ok(()); }
        if set.len() >= 10_000 || next > 4 * 1024 * 1024 {
            return Err("KS catalog member limit".into());
        }
        set.insert(name.to_owned());
        names.bytes = next;
        Ok(())
    }

    pub(super) fn names(&self, value: &Value) -> Result<Vec<String>, Fault> {
        let Some(owner) = Self::owner(value) else { return Ok(Vec::new()) };
        let names = self.0.read().map_err(|_| "Catalog name table unavailable")?;
        Ok(names.by_owner.get(&owner).into_iter().flatten().cloned().collect())
    }

    pub(super) fn contains(&self, value: &Value, key: &Value) -> Result<bool, Fault> {
        let Some(owner) = Self::owner(value) else { return Ok(false) };
        let key = key.text();
        let names = self.0.read().map_err(|_| "Catalog name table unavailable")?;
        Ok(names.by_owner.get(&owner).is_some_and(|set| set.contains(&key)))
    }
}

#[derive(Default)]
pub(crate) struct Globals {
    classes_revision: Arc<std::sync::atomic::AtomicU64>,
    graph: Arc<shared_graph::Graph>,
    scheduler: super::super::scheduler::Scheduler,
    catalog: Option<super::super::database::CatalogMounts>,
}
impl Globals {
    pub(crate) fn catalog(&self) -> Option<&super::super::database::CatalogMounts> {
        self.catalog.as_ref()
    }
}

pub(crate) struct Defaults(pub(super) [(Object, HashMap<String, Value>); 2]);
#[derive(Default)]
pub(super) struct Binding {
    pub(super) globals: Option<Arc<Globals>>,
    local: Option<Rc<shared_graph::Local>>,
    pub(super) shadows: std::collections::HashSet<String>,
}
impl Binding {
    pub(super) fn get(&self, name: &str) -> Result<Option<Value>, Fault> {
        if self.shadows.contains(name) {
            return Ok(None);
        }
        match &self.local {
            Some(local) => local.global(name),
            None => Ok(None),
        }
    }
    pub(super) fn set(&mut self, name: &str, value: &Value) -> Result<(), Fault> {
        if self.shadows.contains(name) {
            return Ok(());
        }
        if let Some(local)=&self.local {
            if !local.set_global(name,value)? {self.shadows.insert(name.into());}
        }
        Ok(())
    }
    pub(super) fn delete(&mut self,name:&str)->Result<(),Fault> {
        if self.shadows.remove(name){return Ok(());}
        if let Some(local)=&self.local {local.delete_global(name)?;}
        Ok(())
    }
}
impl Runtime<'_> {
    fn startup_hosts(&self) -> Option<[Object; 2]> {
        let root = self.scopes[0].borrow();
        let Value::Object(directory) = root.get("this")? else { return None };
        let Value::Application(app) = root.get("Application")? else { return None };
        Some([directory.clone(), app.clone()])
    }
    pub(crate) fn startup_defaults(&self) -> Option<Defaults> {
        Some(Defaults(self.startup_hosts()?.map(|host| {
            let fields = host.borrow().clone();
            (host, fields)
        })))
    }
    pub(super) fn synchronize_shared_database(&self, id: u32) -> Result<(), Fault> {
        if id == 0 { return Ok(()); }
        if let (Some(local), Some(db)) = (&self.shared_graph, &self.dbhost) {
            if let Some(scope) = local.known_scope(id) { db.borrow_mut().import_scope(&scope)?; }
        }
        Ok(())
    }
    pub(crate) fn shared_startup(&self) -> Arc<Globals> {
        self.shared_globals
            .globals
            .as_ref()
            .expect("initialized directory globals")
            .clone()
    }
    pub(crate) fn share_startup(
        &mut self,
        globals: Option<Arc<Globals>>,
        defaults: Option<Defaults>,
    ) -> Result<Arc<Globals>, String> {
        let graph = globals.as_ref().map(|g| g.graph.clone()).unwrap_or_default();
        let Value::Object(directory) = self.scopes[0]
            .borrow()
            .get("this")
            .cloned()
            .ok_or("KS directory missing")?
        else {
            return Err("KS directory is not an object".into());
        };
        let local = shared_graph::Local::new(graph.clone(), &self.scopes[0], &directory, self.sql_properties.clone());
        if let Some(db) = &self.dbhost {
            for (id, base) in self.dbobjects.borrow().iter() {
                local.remember_database(*id, base);
                if let Some(scope) = db.borrow().export_scope(*id) {
                    local.remember_scope(&scope).map_err(|e| e.to_string())?;
                }
            }
        }
        let globals = if let Some(globals) = globals {
            if globals.catalog.is_some() {
                let hosts = self.startup_hosts().ok_or("KS host bindings missing")?;
                local.attach_startup(&self.scopes[0], &hosts).map_err(|e| e.to_string())?;
            }
            globals
        } else {
            let values = self.scopes[0].borrow().clone();
            let complete = local.seed_globals(&values).map_err(|e| e.to_string())?;
            let mut catalog = None;
            if let (true, Some(before), Some(hosts), Some(db)) =
                (complete, defaults, self.startup_hosts(), &self.dbhost)
            {
                if local.seed_host_properties(&before, &hosts).map_err(|e| e.to_string())? {
                    catalog = db.borrow().catalog_mounts();
                }
            }
            Arc::new(Globals {
                classes_revision: self.classes.revision.clone(),
                graph,
                scheduler: self.scheduler.shared(),
                catalog,
            })
        };
        // All executors use the owner's scheduler and KS bindings, including
        // any queue objects held by startup closures. Never edit queue contents.
        self.scheduler = globals.scheduler.shared();
        self.replica_startup = false;
        self.shared_globals.globals = Some(globals.clone());
        self.shared_globals.local = Some(local.clone());
        self.shared_graph = Some(local);
        let classes = self.shared_globals.get(class::ROOT).map_err(|e| e.to_string())?.ok_or("KS Class registry missing")?;
        self.classes.bind(classes, globals.classes_revision.clone()).map_err(|e| e.to_string())?;
        Ok(globals)
    }
    pub(super) fn global_is_shared(&self, name: &str) -> bool {
        !self.authenticating && !self.request_parameters.contains(name)
    }
    pub(super) fn declare(&mut self, name: String, value: Value) {
        if self.request_baseline.is_some() && self.scopes.len() == 1 {
            self.shared_globals.shadows.insert(name.clone());
        }
        self.scopes.last().unwrap().borrow_mut().insert(name, value);
    }
}
