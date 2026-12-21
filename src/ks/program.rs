//! Select executable attributes by their representation, not by form identity.
use super::*;
use crate::db::fields::{Record, Value as FieldValue};

impl Runtime<'_> {
    pub(crate) fn record_program(
        &mut self,
        record: &Record,
        attribute: u16,
        name: &str,
    ) -> Result<Option<Arc<Vec<Stmt>>>, String> {
        let mut source = None;
        let mut code = None;
        let mut present = false;
        for field in record.fields.iter().filter(|f| f.id == attribute) {
            present = true;
            match &field.value {
                FieldValue::Text(_) | FieldValue::TextWithMetadata { .. }
                    if field.wire_type == 4 =>
                {
                    if source.is_some() {
                        return Err(format!("{name}: ambiguous KS source attribute {attribute}"));
                    }
                    source = Some(field);
                }
                FieldValue::Binary { data, .. } if field.compiled_code(attribute).is_some() => {
                    if code.is_some() {
                        return Err(format!(
                            "{name}: ambiguous KS bytecode attribute {attribute}"
                        ));
                    }
                    code = Some(data.as_slice());
                }
                _ => {}
            }
        }
        if !present {
            return Ok(None);
        }
        // The volume owns its program. A text field can be present for
        // display even when only the compiled attribute is executable.
        // Never parse a second representation after an execution error.
        if let Some(code) = code {
            // Generated forms may be instantiated for every row of a list.
            // Keep only the immutable instruction stream. A changed record at
            // the same OID will miss this cache, even within one request.
            if let Some(program) = self.bytecode_programs.get(code) {
                return Ok(Some(program.clone()));
            }
            let program = Arc::new(
                super::super::compiled::parse(code)
                    .map_err(|e| format!("{name}: stored bytecode: {e}"))?,
            );
            const LIMIT: usize = 2 * 1024 * 1024;
            if !code.is_empty() && code.len() <= LIMIT / 2 {
                if self.bytecode_programs.len() >= 128 || self.bytecode_bytes + code.len() > LIMIT {
                    self.bytecode_programs.clear();
                    self.bytecode_bytes = 0;
                }
                self.bytecode_bytes += code.len();
                self.bytecode_programs
                    .insert(code.to_vec(), program.clone());
            }
            return Ok(Some(program));
        }
        let field = source.ok_or_else(|| {
            format!("{name}: attribute {attribute} has no executable text or bytecode")
        })?;
        let source = crate::db::decode(crate::document::bytes(field)?);
        self.parse_cached_named(&source, name).map(Some)
    }

    pub(crate) fn load_startup_record(&mut self, record: &Record) -> Result<(), String> {
        let name = format!("{}/startup", self.path);
        let ast = self
            .record_program(record, 3, &name)?
            .ok_or("startup has no executable attribute")?;
        let previous = self.startup_registry_defaults;
        self.startup_registry_defaults = true;
        let result = self.load_program(&ast).map_err(|e| e.to_string());
        self.startup_registry_defaults = previous;
        result
    }
}
