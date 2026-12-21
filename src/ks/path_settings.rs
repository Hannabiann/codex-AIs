//! Save the properties of the actual mounted directory. The KS caller
//! chooses properties. Transport fields, other catalog objects and host-only
//! descriptors cannot select a registry parent or change a mount.
use super::*;
use crate::db::{registry::Registry, writer::registry::Transaction};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Setting {
    Absent,
    Integer(u32),
    Text(String),
}

fn setting(value: &Value) -> Option<Setting> {
    Some(match value {
        Value::Null => Setting::Absent,
        Value::Number(Number::Integer(n)) => Setting::Integer(*n as u32),
        Value::String(_) | Value::Number(Number::Real(_)) | Value::Bool(_) => {
            Setting::Text(value.text())
        }
        _ => return None,
    })
}

fn protected(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.is_empty()
        || name.contains('\0')
        || matches!(
            name.as_str(),
            "path"
                | "type"
                | "mappedto"
                | "access"
                | "authparam"
                | "base"
                | "config"
                | "vol"
                | "globals"
                | "at"
                | "savestate"
                | "authscript"
        )
        || ["base", "redact"].iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        })
}

type Snapshot = std::collections::BTreeMap<String, Setting>;

/// Mutable KS strings can change through an alias. Keep detached scalars for
/// comparisons, including after several SaveState calls from one handler.
fn scalars(dir: &Object) -> Snapshot {
    dir.borrow()
        .iter()
        .filter_map(|(k, v)| {
            if protected(k) {
                return None;
            }
            Some((k.clone(), setting(v)?))
        })
        .collect()
}

fn entry(r: &Registry, parent: u32, name: &str) -> Result<Option<Setting>, String> {
    let Some(v) = r.query(parent, name)? else {
        return Ok(None);
    };
    Ok(Some(match v.kind.as_str() {
        "REG_DWORD" => Setting::Integer(
            v.value
                .parse::<u32>()
                .or_else(|_| v.value.parse::<i32>().map(|v| v as u32))
                .map_err(|_| "Invalid numeric directory property")?,
        ),
        "REG_SZ" => Setting::Text(v.value.clone()),
        _ => return Err("Unsupported directory value type".into()),
    }))
}

fn parent_id(reg: &Registry, path: &str) -> Result<u32, String> {
    let mut parent = None;
    for &id in &reg.key(reg.root)?.children {
        if reg.query(id, "Path")?.is_some_and(|e| {
            e.value
                .trim_end_matches('/')
                .eq_ignore_ascii_case(path.trim_end_matches('/'))
        }) && parent.replace(id).is_some()
        {
            return Err("Ambiguous registry path".into());
        }
    }
    parent.ok_or_else(|| "Directory registry key absent".into())
}

pub(super) struct DirectoryState {
    saved: Snapshot,
}

pub(super) fn snapshot(dir: &Object) -> DirectoryState {
    DirectoryState {
        saved: scalars(dir),
    }
}

impl DirectoryState {
    fn changed(&self, dir: &Object) -> Result<(Snapshot, Vec<(String, Setting)>), String> {
        let mut next = scalars(dir);
        // Non-scalars have no persistent representation. Replacing an
        // existing scalar by a runtime object therefore clears its old
        // DB4 entry, without serializing that object or touching other keys.
        for name in self.saved.keys() {
            if !next.contains_key(name) {
                next.insert(name.clone(), Setting::Absent);
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut changes = Vec::new();
        for (name, v) in &next {
            if self.saved.get(name).unwrap_or(&Setting::Absent) == v {
                continue;
            }
            if !seen.insert(name.to_lowercase()) {
                return Err("Ambiguous directory property".into());
            }
            changes.push((name.clone(), v.clone()));
        }
        Ok((next, changes))
    }
}

impl Runtime<'_> {
    pub(super) fn save_path_settings(&mut self, receiver: Option<Value>) -> Result<Value, Fault> {
        let Some(Value::Object(dir) | Value::ReadOnlyObject(dir)) = receiver else {
            return Err(Fault::api(7002, "SaveState requires a directory"));
        };
        let staged = self.settings_edit.is_some();
        let current = self
            .request_baseline
            .as_ref()
            .is_some_and(|(_, object, _)| Rc::ptr_eq(object, &dir));
        if !staged && !(current && self.registry_write_allowed && self.path_state.is_some()) {
            return Err(Fault::api(
                7002,
                "SaveState requires an authenticated settings request",
            ));
        }
        let registry = self.registry.as_ref().ok_or("Registry unavailable")?;
        let (parent, directory) = if let Some(edit) = &self.settings_edit {
            let parent = edit
                .objects
                .iter()
                .find(|(object, id, _)| {
                    *id != edit.transaction.registry.root && Rc::ptr_eq(object, &dir)
                })
                .map(|(_, id, _)| *id)
                .ok_or("Invalid directory receiver")?;
            (
                parent,
                edit.directories
                    .get(&parent)
                    .ok_or("Missing directory view")?,
            )
        } else {
            (
                parent_id(registry, &self.path)?,
                self.path_state.as_ref().ok_or("Directory state missing")?,
            )
        };
        let (next, changes) = directory.changed(&dir)?;
        if !changes.is_empty() {
            let expected = registry.clone();
            let path = expected
                .query(parent, "Path")?
                .ok_or("Missing directory path")?
                .value
                .clone();
            self.apply_registry_change(|tx: &mut Transaction| {
                if parent_id(&tx.registry, &path)? != parent {
                    return Err("Настройки изменились. Откройте форму заново.".into());
                }
                for (name, proposed) in &changes {
                    let now = entry(&tx.registry, parent, name)?;
                    if now.as_ref().unwrap_or(&Setting::Absent) == proposed {
                        continue;
                    }
                    if entry(&expected, parent, name)? != now {
                        return Err("Настройки изменились. Откройте форму заново.".into());
                    }
                    match proposed {
                        Setting::Absent => tx.delete_value(parent, name)?,
                        Setting::Text(text) => {
                            tx.set_host_property(parent, name, "REG_SZ", Some(text))?
                        }
                        Setting::Integer(n) => {
                            tx.set_host_property(parent, name, "REG_DWORD", Some(&n.to_string()))?
                        }
                    }
                }
                Ok(())
            })?;
        }
        if let Some(edit) = &mut self.settings_edit {
            edit.saved = true;
            edit.directories
                .get_mut(&parent)
                .ok_or("Missing directory view")?
                .saved = next;
        } else {
            self.path_state = Some(DirectoryState { saved: next });
        }
        Ok(Value::Null)
    }
}
