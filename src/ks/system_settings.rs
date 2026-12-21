use super::*;
use crate::db::writer::registry::Transaction;

pub(super) struct Settings {
    pub transaction: Transaction,
    pub objects: Vec<(Object, u32, HashMap<String, Value>)>,
    pub saved: bool,
    pub directories: HashMap<u32, path_settings::DirectoryState>,
    pub scheduler: super::super::scheduler::Scheduler,
}
fn scalar(value: &Value) -> Result<Option<(String, String)>, String> {
    Ok(match value {
        // Config assignment is distinct from SaveState on a directory.
        // DeleteValue is a distinct registry operation.
        Value::Null => Some(("REG_SZ".into(), String::new())),
        Value::String(s) => Some(("REG_SZ".into(), s.to_string())),
        Value::Number(n)
            if n.is_finite()
                && *n >= i32::MIN as f64
                && *n <= i32::MAX as f64
                && n.fract() == 0.0 =>
        {
            Some(("REG_DWORD".into(), value.text()))
        }
        Value::Bool(b) => Some(("REG_DWORD".into(), u8::from(*b).to_string())),
        _ => return Err("Настройка должна быть строкой или целым числом".into()),
    })
}
impl Runtime<'_> {
    pub fn load_system_settings_view(&mut self) -> Result<(), String> {
        self.settings_generation = u64::MAX;
        self.refresh_system_settings()
    }
    pub fn refresh_system_settings(&mut self) -> Result<(), String> {
        if self.settings_edit.is_some() {
            return Ok(());
        }
        // A standalone KS runtime may have an in-memory registry for file
        // access without an Application.Config or a mounted config.db4.
        if self.config.is_none() {
            return Ok(());
        }
        let Some(reg) = self.registry.as_ref() else {
            return Ok(());
        };
        let Some(root) = &self.data_root else {
            return Ok(());
        };
        let path = std::path::Path::new(root)
            .join("config.db4")
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let generation = crate::db::writer::generation(&path);
        if generation == self.settings_generation {
            return Ok(());
        }
        let transaction = Transaction::open(&path, reg.root)?;
        self.settings_revision = transaction.revision();
        self.apply_registry(&transaction.registry)?;
        self.settings_generation = generation;
        Ok(())
    }
    fn apply_registry(&mut self, reg: &crate::db::registry::Registry) -> Result<(), String> {
        let old = self.settings_view.as_ref().or(self.registry.as_ref())
            .ok_or("Registry unavailable")?;
        let apply = |object: &Object, id: u32| -> Result<(), String> {
            let mut o = object.borrow_mut();
            if old.contains(id) {
                for e in &old.key(id)?.values {
                    o.remove(&e.name);
                }
            }
            let mut names = std::collections::HashSet::new();
            for e in &reg.key(id)?.values {
                // QueryValue selects the first OID when native catalogs retain
                // duplicate names. Refresh must use the same precedence.
                if !names.insert(e.name.to_lowercase()) {
                    continue;
                }
                let v = if e.kind == "REG_DWORD" {
                    // Enumeration reads a signed 32-bit decimal with
                    // saturation even if the field was written as %lu.
                    Value::integer(super::super::sql_values::integer(&e.value) as i32 as i64)
                } else {
                    Value::String(e.value.clone().into())
                };
                o.insert(e.name.clone(), v);
            }
            Ok(())
        };
        if let Some(o) = &self.config {
            apply(o, reg.root)?;
        }
        let current = self.get("this").map_err(|e| e.to_string())?;
        let paths = self.settings_paths();
        for &id in &reg.key(reg.root)?.children {
            let Some(e) = reg.query(id, "Path")? else {
                continue;
            };
            if e.value.trim_end_matches('/') == self.path.trim_end_matches('/') {
                if let Value::Object(o) = &current {
                    apply(o, id)?;
                }
            }
            for o in &paths {
                if o.borrow().get("Path").is_some_and(|v| v.text() == e.value) {
                    apply(o, id)?;
                }
            }
        }
        self.settings_view = Some(reg.clone());
        self.registry = Some(reg.clone());
        Ok(())
    }
    pub(super) fn settings_paths(&self) -> Vec<Object> {
        let Ok(Value::Application(app)) = self.get("Application") else {
            return vec![];
        };
        let Some(Value::Paths(paths)) = app.borrow().get("Paths").cloned() else {
            return vec![];
        };
        let result = paths
            .borrow()
            .values()
            .filter_map(|v| match v {
                Value::ReadOnlyObject(o) | Value::Object(o) => Some(o.clone()),
                _ => None,
            })
            .collect();
        result
    }
    pub fn prepare_system_settings(&mut self, revision: &str) -> Result<(), String> {
        let root = self.registry.as_ref().ok_or("Registry unavailable")?.root;
        let path = std::path::Path::new(self.data_root.as_deref().ok_or("Data root unavailable")?)
            .join("config.db4");
        let transaction = Transaction::open(&path, root)?;
        if transaction.revision() != revision {
            return Err("Настройки изменились. Откройте форму заново.".into());
        }
        let mut objects = Vec::new();
        // Only genuine host configuration objects may write; request fields
        // cannot supply a registry parent or impersonate SaveState's receiver.
        if let Some(config) = &self.config {
            objects.push((config.clone(), root, config.borrow().clone()));
        }
        let directory = self
            .request_baseline
            .as_ref()
            .ok_or("Settings require HTTP request")?
            .1
            .clone();
        shared_graph::refresh(&directory).map_err(|e| e.to_string())?;
        for &id in &transaction.registry.key(root)?.children {
            let Some(e) = transaction.registry.query(id, "Path")? else {
                continue;
            };
            if e.value.trim_end_matches('/') == self.path.trim_end_matches('/') {
                objects.push((directory.clone(), id, directory.borrow().clone()));
            }
            if e.value == "/99" {
                for o in self.settings_paths() {
                    if o.borrow().get("Path").is_some_and(|v| v.text() == "/99") {
                        objects.push((o.clone(), id, o.borrow().clone()));
                    }
                }
            }
        }
        let directories = objects.iter()
            .filter(|(_,id,_)| *id != root)
            .map(|(o,id,_)| (*id, path_settings::snapshot(o)))
            .collect();
        if !objects.iter().any(|(o, _, _)| Rc::ptr_eq(o, &directory)) {
            return Err("Directory registry key absent".into());
        }
        let mut strings = shared_graph::DetachedText::default();
        for (object, _, _) in &objects {
            for value in object.borrow_mut().values_mut() { strings.detach(value); }
        }
        if let Some(local) = &self.shared_graph { local.begin_settings(strings); }
        self.settings_edit = Some(Settings {
            directories,
            transaction,
            objects,
            saved: false,
            scheduler: self.scheduler.clone(),
        });
        Ok(())
    }
    pub(super) fn assign_config_setting(
        &mut self,
        o: &Object,
        key: &str,
        v: Value,
    ) -> Result<(), Fault> {
        let edit = self.settings_edit.as_mut().ok_or(
            "Application.Config writes require an authenticated system-settings submission",
        )?;
        let parent = edit
            .objects
            .iter()
            .find(|(obj, _, _)| Rc::ptr_eq(obj, o))
            .map(|x| x.1)
            .ok_or("Read-only host object")?;
        // PathPool properties are flushed by SaveState; Config writes are staged immediately.
        if parent == edit.transaction.registry.root {
            let next = scalar(&v)?;
            edit.transaction.set_host_property(
                parent,
                key,
                next.as_ref().map_or("REG_SZ", |p| p.0.as_str()),
                next.as_ref().map(|p| p.1.as_str()),
            )?;
            self.registry = Some(edit.transaction.registry.clone());
        }
        o.borrow_mut().insert(key.into(), v);
        Ok(())
    }
    pub fn commit_system_settings(&mut self) -> Result<(), String> {
        let Some(edit) = self.settings_edit.take() else {
            return Ok(());
        };
        let publication = if let Some(local) = &self.shared_graph {
            if edit.saved {
                let before = self.request_baseline.as_ref().and_then(|(_, d, _)| {
                    edit.objects.iter().find(|(o, _, _)| Rc::ptr_eq(o, d))
                });
                match before {
                    Some((_, _, before)) => local.prepare_publication(before).map(Some).map_err(|e|e.to_string()),
                    None => Err("Settings directory unavailable".to_string()),
                }
            } else {
                local.cancel_settings();
                Ok(None)
            }
        } else { Ok(None) };
        // Restore host views even on a failed or cancelled publication.
        for (o, _, before) in &edit.objects {
            *o.borrow_mut() = before.clone();
        }
        self.settings_generation = u64::MAX;
        if !edit.saved {
            return Err("Настройки не сохранены: штатный обработчик не завершил SaveState".into());
        }
        let publication = publication?;
        self.settings_revision = self.scheduler.publish_after(edit.scheduler, || {
            let revision = edit.transaction.commit()?;
            if let Some(changes) = publication { changes.publish(); }
            Ok(revision)
        })?;
        Ok(())
    }
    pub(super) fn settings_at(
        &mut self,
        receiver: Option<Value>,
        args: &[Value],
    ) -> Result<Value, Fault> {
        let Some(Value::ReadOnlyObject(o)) = receiver else {
            return Err("PathPool At receiver required".into());
        };
        if self.http_replica {
            return Err("This KS action requires the catalog owner executor".into());
        }
        if !self.settings_paths().iter().any(|p| Rc::ptr_eq(p, &o)) {
            return Err("Invalid At directory".into());
        }
        let [Value::String(script), Value::String(time)] = args else {
            return Err("Directory At expects script and time".into());
        };
        let Some(when) = super::super::scheduler::parse_time(&time.borrow()) else {
            return Ok(Value::Bool(false));
        };
        let path = o
            .borrow()
            .get("Path")
            .ok_or("PathPool directory absent")?
            .text();
        let (now, day, minute) = super::super::scheduler::clock()?;
        self.settings_edit
            .as_mut()
            .ok_or("Settings POST required")?
            .scheduler
            .schedule(
                format!("{}/{script}", path.trim_end_matches('/')),
                when,
                now,
                day,
                minute,
            )?;
        Ok(Value::Bool(true))
    }
    pub(super) fn abort_system_settings(&mut self) {
        if let Some(edit) = self.settings_edit.take() {
            if let Some(local) = &self.shared_graph { local.cancel_settings(); }
            for (o, _, before) in edit.objects {
                *o.borrow_mut() = before;
            }
            self.settings_generation = u64::MAX;
        }
    }
}
