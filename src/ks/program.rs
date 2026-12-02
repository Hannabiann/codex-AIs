//! Select executable attributes by their representation, not by form identity.
use super::*;
use crate::db::fields::{Record, Value as FieldValue};

impl Runtime<'_> {
    pub(crate) fn record_program(
        &mut self,
        record: &Record,
        attribute: u16,
        name: &str,
        adapt: impl FnOnce(&str) -> String,
    ) -> Result<Option<Arc<Vec<Stmt>>>, String> {
        let mut source = None;
        let mut code = None;
        let mut present = false;
        for field in record.fields.iter().filter(|f| f.id == attribute) {
            present = true;
            match &field.value {
                FieldValue::Text(_) | FieldValue::TextWithMetadata { .. }
                    if field.wire_type == 4 => {
                    if source.is_some() { return Err(format!("{name}: ambiguous KS source attribute {attribute}")); }
                    source = Some(crate::db::decode(crate::document::bytes(field)?));
                }
                FieldValue::Binary { data, .. } if field.compiled_code(attribute).is_some() => {
                    if code.is_some() { return Err(format!("{name}: ambiguous KS bytecode attribute {attribute}")); }
                    code = Some(data.as_slice());
                }
                _ => {}
            }
        }
        if !present { return Ok(None); }
        let adapted = source.as_deref().map(adapt);
        // Native executes the saved program even when its valid source has
        // since changed. Explicit compatibility/UI transformations still need
        // their transformed program until those adapters move to host APIs.
        let transformed = source.as_ref().zip(adapted.as_ref()).is_some_and(|(a, b)| a != b);
        if let Some(code) = code.filter(|_| !transformed) {
            return super::super::compiled::parse(code).map(|ast| Some(Arc::new(ast)))
                .map_err(|e| format!("{name}: stored bytecode: {e}"));
        }
        // Empty saved source must not hide executable bytecode. With no code,
        // an empty text attribute remains a valid no-op.
        if let Some(source) = adapted.filter(|s| !s.trim().is_empty() || code.is_none()) {
            let previous_fault = self.diagnostics.fault.clone();
            let previous_location = self.diagnostics.location.clone();
            match self.parse_cached_named(&source, name) {
                Ok(ast) => return Ok(Some(ast)),
                Err(syntax) => {
                    let Some(code) = code else { return Err(syntax); };
                    match super::super::compiled::parse(code) {
                        Ok(ast) => {
                            // This is preparation only: no statement has run.
                            // Never retry bytecode after an execution failure.
                            self.diagnostics.fault = previous_fault;
                            self.diagnostics.location = previous_location;
                            return Ok(Some(Arc::new(ast)));
                        }
                        Err(error) => return Err(format!("{syntax}; {name}: stored bytecode: {error}")),
                    }
                }
            }
        }
        let code = code.ok_or_else(|| format!("{name}: attribute {attribute} has no executable text or bytecode"))?;
        super::super::compiled::parse(code).map(|ast| Some(Arc::new(ast)))
            .map_err(|e| format!("{name}: stored bytecode: {e}"))
    }

    pub(crate) fn load_startup_record(&mut self, record: &Record) -> Result<(), String> {
        let name = format!("{}/startup", self.path);
        let ast = self.record_program(record, 3, &name, str::to_owned)?
            .ok_or("startup has no executable attribute")?;
        let previous = self.startup_registry_defaults;
        self.startup_registry_defaults = true;
        let result = self.load_program(&ast).map_err(|e| e.to_string());
        self.startup_registry_defaults = previous;
        result
    }
}
