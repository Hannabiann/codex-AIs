//! Request-scoped write policy for KS archive operations.
use super::{Fault, Rc, Runtime, Value};
use crate::db::fields::Record;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Access {
    active: bool,
    selected: HashSet<u32>,
    denied: Option<u16>,
    can_write: bool,
}

impl Access {
    pub fn request(
        path: &str,
        command: &str,
        method: &str,
        authenticated: bool,
        scheduled: bool,
    ) -> Self {
        let allowed =
            !scheduled && authenticated && matches!(path, "/20a" | "/20a/") && command == "arx";
        Self {
            active: allowed,
            can_write: allowed && method == "POST",
            selected: HashSet::new(),
            denied: None,
        }
    }

    pub(super) fn restrict_to_submission(
        &mut self,
        query: &[(String, String)],
        form: &[(String, String)],
    ) {
        if !self.can_write {
            return;
        }
        // The same checkbox name may occur once per record. Never combine a
        // selection supplied in the URL with a second POST selection.
        let values = |(name, _): &&(String, String)| name == "nm_cases";
        if query.iter().any(|item| values(&item)) && form.iter().any(|item| values(&item)) {
            return;
        }
        // Keep the decoded request as the upper bound on writable IDs.
        // Reject the whole list on a malformed ID.
        let ids: Option<HashSet<u32>> = query
            .iter()
            .chain(form)
            .filter(values)
            .flat_map(|(_, list)| list.split(';'))
            .map(|raw| raw.trim().parse::<u32>().ok().filter(|v| *v != 0))
            .collect();
        self.selected = ids.unwrap_or_default();
    }
}

impl Runtime<'_> {
    pub(crate) fn archive_denial(&self) -> Option<u16> {
        self.archive_access.denied
    }

    /// The form chooses its mode and runs all its own validation. Check the
    /// capability only at the write boundary. A callback never grants general
    /// editing privileges to its callees, even during a nested Execute.
    fn archive_worker_active(&self) -> Result<bool, Fault> {
        let Some(Value::Object(mode)) = self.get_binding("mp_g_mode")? else {
            return Ok(false);
        };
        let Some(Value::Object(entries)) = Self::property(&mode, "__ascPagemodes")? else {
            return Ok(false);
        };
        let Some(Value::String(id)) = Self::property(&mode, "sPagemodeId")? else {
            return Ok(false);
        };
        let id = id.to_string();
        let Some(Value::Object(entry)) = Self::property(&entries, &id)? else {
            return Ok(false);
        };
        let Some(Value::Function(handler)) = Self::property(&entry, "fnPagemode")? else {
            return Ok(false);
        };
        if !self.calls.iter().rev().any(|frame| {
            Rc::ptr_eq(&handler, &frame.function)
                && frame
                    .receiver
                    .as_ref()
                    .is_some_and(|this| this.as_ptr() == Rc::as_ptr(&mode))
        }) || !matches!(
            Self::property(&mode, "bfRegistrar")?,
            Some(Value::Bool(true))
        ) {
            return Ok(false);
        }
        for role in ["PMWK_GIVEOUT", "PMWK_RETURN", "PMWK_SAVE_DATE"] {
            if matches!(self.get_binding(role)?, Some(Value::String(name)) if name.to_string() == id)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn check_archive_write(
        &mut self,
        scope: u32,
        oid: u32,
        expected: Option<&Record>,
        record: &Record,
        redirected: bool,
    ) -> Result<bool, Fault> {
        let access = &self.archive_access;
        if !access.active {
            return Ok(false);
        }
        if access.can_write
            && scope == 0
            && !redirected
            && access.selected.contains(&oid)
            && record.integer(1024) == Some(oid)
            && expected.is_some_and(|r| r.integer(1024) == Some(oid) && r.area == record.area)
            && self.archive_worker_active()?
        {
            return Ok(true);
        }
        self.archive_access.denied = Some(if access.can_write { 403 } else { 405 });
        Err("Запись в архив разрешена только для выбранных объектов из формы архивариуса".into())
    }
}
