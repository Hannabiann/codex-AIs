//! Startup bindings shared by the executors of a virtual directory.
//! Transferable values and supported host handles use the common object arena.
use super::*;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Globals {
    classes_revision: Arc<std::sync::atomic::AtomicU64>,
    graph: Arc<shared_graph::Graph>,
    scheduler: super::super::scheduler::Scheduler,
}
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
    pub(super) fn synchronize_shared_database(&self, id: u32) -> Result<(), Fault> {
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
    ) -> Result<Arc<Globals>, String> {
        let seed = globals.is_none();
        let globals = globals.unwrap_or_else(|| Arc::new(Globals {
            classes_revision: self.classes.revision.clone(),
            graph: Default::default(),
            scheduler: self.scheduler.shared(),
        }));
        self.scheduler = globals.scheduler.shared();
        let Value::Object(directory) = self.scopes[0]
            .borrow()
            .get("this")
            .cloned()
            .ok_or("KS directory missing")?
        else {
            return Err("KS directory is not an object".into());
        };
        let local = shared_graph::Local::new(globals.graph.clone(), &self.scopes[0], &directory);
        if let Some(db) = &self.dbhost {
            for id in self.dbobjects.borrow().keys() {
                if let Some(scope) = db.borrow().export_scope(*id) {
                    local.remember_scope(&scope).map_err(|e| e.to_string())?;
                }
            }
        }
        if seed {
            let values = self.scopes[0].borrow().clone();
            local.seed_globals(&values).map_err(|e| e.to_string())?;
        }
        self.shared_globals.globals = Some(globals.clone());
        self.shared_globals.local = Some(local.clone());
        self.shared_graph = Some(local);
        let classes = self.shared_globals.get(class::ROOT).map_err(|e| e.to_string())?.ok_or("KS Class registry missing")?;
        self.classes.bind(classes, globals.classes_revision.clone()).map_err(|e| e.to_string())?;
        Ok(globals)
    }
    pub(super) fn global_is_shared(&self, name: &str) -> bool {
        !self.request_parameters.iter().any(|p| p == name)
    }
    pub(super) fn declare(&mut self, name: String, value: Value) {
        if self.request_baseline.is_some() && self.scopes.len() == 1 {
            self.shared_globals.shadows.insert(name.clone());
        }
        self.scopes.last().unwrap().borrow_mut().insert(name, value);
    }
}
