//! Request-scoped access for the verified archive issue/return handlers.
use super::{Fault, Runtime, Value};

#[derive(Default)]
pub(super) struct Access {
    can_write: bool,
    legacy_entry: bool,
}

impl Access {
    pub fn request(
        path: &str,
        command: &str,
        query: &str,
        method: &str,
        authenticated: bool,
        has_body: bool,
        scheduled: bool,
    ) -> Self {
        let allowed =
            !scheduled && authenticated && matches!(path, "/20a" | "/20a/") && command == "arx";
        Self {
            can_write: allowed && method == "POST",
            // An old menu entry, not a submitted worker operation. Numeric IDs
            // changed in later KS revisions; never remap a POST or its objects.
            legacy_entry: allowed
                && method == "GET"
                && !has_body
                && matches!(query, "arx&mode=7&force" | "arx&mode=7&force="),
        }
    }
}

impl Runtime<'_> {
    /// The old menu points to numeric mode 7 even in the release where
    /// that slot was reassigned. Never translate a user submission, a
    /// request with object parameters or a newer, unrecognized program.
    pub(crate) fn prepare_archive_entry(&mut self, record: &crate::db::fields::Record) -> Result<(), String> {
        if !self.archive_access.legacy_entry || !self.request_mode_is("7") {
            return Ok(());
        }
        let executable = record.fields.iter().find_map(|f| f.compiled_code(3))
            .or_else(|| record.source());
        if let Some(bytes) = executable {
            let expected = match bytes.len() {
                453797 => [143, 8, 47, 255, 20, 158, 71, 192, 86, 134, 174, 241, 131, 170, 231, 87, 139, 27, 9, 221, 234, 171, 33, 167, 89, 155, 255, 190, 224, 239, 51, 137],
                447943 => [149, 69, 112, 55, 211, 27, 198, 218, 152, 129, 55, 15, 108, 45, 13, 195, 26, 120, 48, 70, 44, 211, 146, 0, 200, 63, 153, 168, 163, 185, 44, 208],
                310633 => [164, 49, 86, 8, 175, 52, 222, 247, 138, 193, 242, 203, 180, 56, 105, 59, 112, 58, 115, 155, 185, 187, 97, 85, 246, 252, 238, 131, 146, 113, 184, 25],
                _ => return Ok(()),
            };
            if super::super::source_compat::fingerprint::sha256(bytes) == expected {
                let target = self.scopes[0].borrow().get("this").cloned()
                    .ok_or("Missing request object")?;
                self.assign_member(target, "mode".into(), Value::String("arxgiveout".into()))
                    .map_err(|e| format!("Archive menu: {e:?}"))?;
            }
        }
        Ok(())
    }

    pub(super) fn authorize_archive_write(&mut self, owner: &Value) -> Result<bool, Fault> {
        if !self.archive_access.can_write {
            return Err(
                "Выдача и возврат из архива требуют авторизованной отправки формы POST".into(),
            );
        }
        if !matches!(self.member(owner.clone(), "bfRegistrar".into())?, Value::Bool(true)) {
            let key = "_noAccess".to_owned();
            let deny = self.member_for_call(owner.clone(), key.clone())?;
            self.call_host(deny, vec![Value::String("Выдача и возврат из архива".into())],
                Some(owner.clone()), key)?;
            return Ok(false);
        }
        Ok(true)
    }
}
