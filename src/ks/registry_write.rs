//! Registry mutations belong to the host API, not to individual application forms.
use super::*;
use crate::db::writer::registry::Transaction;

enum Change {
    Create(String),
    Set { parent: u32, name: String, kind: &'static str, value: String },
    DeleteValue(u32, String),
    DeleteKey(String),
}
fn argument(args: &[Value], index: usize) -> Result<String, Fault> {
    let value = args.get(index).unwrap_or(&Value::Null);
    // Native coercion reads invalid pointers for non-scalar objects. Never
    // reproduce those crashes; scalars use the normal KS text conversion.
    if !matches!(value, Value::Null | Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Decimal(_)) {
        return Err(Fault::api(7002, "Registry argument must be scalar"));
    }
    Ok(value.text().split('\0').next().unwrap_or("").into())
}
fn path(text: &str, create: bool) -> Result<Option<String>, Fault> {
    if text.len() > 4096 { return Err(Fault::api(7002, "Registry path too long")); }
    let parts: Vec<_> = text.strip_prefix('\\').unwrap_or(text).split('\\').collect();
    if parts.len() < 3 || !parts[..3].iter().zip(["SOFTWARE", "Kodeks", "Web"])
        .all(|(a, b)| a.eq_ignore_ascii_case(b)) {
        // Only config.db4's mounted Web tree is exposed, never the OS registry.
        return Ok(None);
    }
    let mut result = "SOFTWARE\\Kodeks\\Web".to_owned();
    for (i, part) in parts[3..].iter().enumerate() {
        if part.is_empty() {
            if !create && i + 3 != parts.len() - 1 { return Ok(None); }
            break;
        }
        result.push('\\'); result.push_str(part);
    }
    Ok(Some(result))
}
impl Change {
    fn apply(&self, tx: &mut Transaction) -> Result<(), String> {
        match self {
            Self::Create(path) => tx.create_key(path),
            Self::Set { parent, name, kind, value } => {
                if !tx.registry.contains(*parent) { return Err("Registry key was deleted".into()); }
                tx.set_native(*parent, name, kind, value)
            }
            Self::DeleteValue(parent, name) => tx.delete_value(*parent, name),
            Self::DeleteKey(path) => tx.delete_key(path),
        }
    }
}
impl Runtime<'_> {
    pub(super) fn write_registry(&mut self, id: u32, method: &str, args: &[Value]) -> Result<Value, Fault> {
        let change = match method {
            "CreateKey" | "DeleteKey" => {
                let Some(path) = path(&argument(args, 0)?, method == "CreateKey")? else { return Ok(Value::Null); };
                if method == "DeleteKey" && path == "SOFTWARE\\Kodeks\\Web" {
                    return Err(Fault::api(7002, "Cannot remove the mounted registry root"));
                }
                if method == "CreateKey" { Change::Create(path) } else { Change::DeleteKey(path) }
            }
            "SetValue" => {
                let name = argument(args, 0)?;
                let kind = super::super::sql_values::integer(&argument(args, 1)?);
                let value = argument(args, 2)?;
                let (kind, value) = match kind {
                    1 => ("REG_SZ", value),
                    4 => ("REG_DWORD", super::super::sql_values::integer(&value).to_string()),
                    _ => return Ok(Value::Null), // native wrapper ignores other types
                };
                Change::Set { parent: id, name, kind, value }
            }
            "DeleteValue" => Change::DeleteValue(id, argument(args, 0)?),
            _ => return Err(Fault::api(7010, "Unknown registry operation")),
        };
        self.apply_registry_change(|tx| change.apply(tx))
    }

    /// Reuse the request's transaction or private report overlay. The
    /// closure must be replayable and may modify only this DB4 transaction.
    pub(super) fn apply_registry_change(
        &mut self,
        apply: impl Fn(&mut Transaction) -> Result<(), String>,
    ) -> Result<Value, Fault> {
        if let Some(edit) = self.settings_edit.as_mut() {
            apply(&mut edit.transaction).map_err(|e| Fault::api(7002, e))?;
            self.registry = Some(edit.transaction.registry.clone());
            return Ok(Value::Null);
        }
        if !self.registry_write_allowed && !self.startup_registry_defaults {
            return Err(Fault::api(7002, "Registry writes require an authenticated request or stored startup/job"));
        }
        let reg = self.registry.as_ref().ok_or("Registry unavailable")?;
        let root = reg.root;
        let file = std::path::Path::new(self.data_root.as_deref().ok_or("Data root unavailable")?).join("config.db4");
        // The stock server treats startup defaults as best-effort.  Some
        // installations deliberately expose the data tree read-only to the
        // web process, while still allowing all pages and reports to start.
        // Do not turn that harmless default-setting attempt into a 501.  An
        // authenticated settings submission remains a hard error below.
        let startup_write_denied = |error: &str| {
            self.startup_registry_defaults
                && (error.contains("os error 5")
                    || error.contains("Access is denied")
                    || error.contains("Отказано в доступе"))
        };
        // A report must not combine its old view with live registry values.
        // All mutations are visible in its local view and discarded at end.
        if crate::db::writer::report::active() {
            if self.registry_overlay.is_none() {
                self.registry_overlay = Some((reg.clone(), Transaction::open(&file, root)?));
            }
            let (_, tx) = self.registry_overlay.as_mut().unwrap();
            apply(tx).map_err(|e| Fault::api(7002, e))?;
            self.registry = Some(tx.registry.clone());
            return Ok(Value::Null);
        }
        // Each host call publishes one atomic DB4 change, including a complete
        // subtree deletion. Rebase only this call after an unrelated writer;
        // never replay the KS program or overwrite an entire stale image.
        loop {
            crate::execution::check()?;
            let mut tx = match Transaction::open(&file, root) {
                Ok(tx) => tx,
                Err(error) if startup_write_denied(&error) => {
                    eprintln!("Skipping read-only startup registry default: {error}");
                    return Ok(Value::Null);
                }
                Err(error) => return Err(error.into()),
            };
            apply(&mut tx).map_err(|e| Fault::api(7002, e))?;
            let next = tx.registry.clone();
            match tx.commit() {
                Ok(revision) => {
                    self.registry = Some(next);
                    self.settings_revision = revision;
                    self.settings_generation = u64::MAX;
                    return Ok(Value::Null);
                }
                Err(e) if e == "Настройки изменились. Откройте форму заново." => std::thread::yield_now(),
                Err(e) if startup_write_denied(&e) => {
                    eprintln!("Skipping read-only startup registry default: {e}");
                    return Ok(Value::Null);
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}
