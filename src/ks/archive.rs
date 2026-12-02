//! Request-scoped access for the verified archive issue/return handlers.
use super::{Fault, Runtime, Value};

#[derive(Default)]
pub(super) struct Access {
    can_write: bool,
    pub legacy_entry: bool,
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
    pub(super) fn archive_begin_write(&mut self) -> Result<Value, Fault> {
        if !self.archive_access.can_write {
            return Err(
                "Выдача и возврат из архива требуют авторизованной отправки формы POST".into(),
            );
        }
        self.document_write_allowed = true;
        Ok(Value::Null)
    }
}
