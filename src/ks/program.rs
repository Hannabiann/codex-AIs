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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::fields::Field;
    fn record(source: Option<&str>, code_source: Option<&str>, attr: u16) -> Record {
        let mut fields = Vec::new();
        if let Some(source) = source {
            fields.push(Field { id: attr, wire_type: 4,
                value: crate::db::writer::plain_text(source.as_bytes().to_vec()).unwrap() });
        }
        if let Some(source) = code_source {
            fields.push(Field { id: attr, wire_type: 8, value: FieldValue::Binary {
                data: crate::ks::compiler::compile(source).unwrap(), kind: Some(attr), file: None } });
        }
        Record { area: 900, flags: 0, fields: fields.into() }
    }
    #[test]
    fn executable_selection_does_not_depend_on_oid_or_attribute_number() {
        for attr in [3, 7, 9, 37] {
            for source in [None, Some(""), Some(" \r\n"), Some("function broken(){ // missing brace")] {
                let mut runtime = Runtime::new("/test");
                let rec = record(source, Some("Output().PrintS('compiled');"), attr);
                let ast = runtime.record_program(&rec, attr, "any form", str::to_owned).unwrap().unwrap();
                assert_eq!(runtime.render(&ast).unwrap(), "compiled");
                assert!(runtime.diagnostics.fault.is_none());
            }
        }
    }
    #[test]
    fn startup_bytecode_defines_functions_and_unwinds_initialization_on_failure() {
        for source in [None, Some(""), Some("var incomplete=")] {
            let mut runtime = Runtime::new("/arbitrary");
            runtime.load_startup_record(&record(source, Some("var loaded=41;function answer(){return loaded+1;}"), 3)).unwrap();
            let ast = runtime.parse_cached("Output().PrintS(answer());").unwrap();
            assert_eq!(runtime.render(&ast).unwrap(), "42");
            assert!(!runtime.startup_registry_defaults);
            assert!(runtime.load_startup_record(&record(None, Some("throw 'startup failed';"), 3)).is_err());
            assert!(!runtime.startup_registry_defaults);
        }
    }
    #[test]
    fn saved_bytecode_precedes_valid_text_and_execution_is_never_retried() {
        let rec = record(Some("this.count+=100;"), Some("this.count+=1;throw 'failed';"), 3);
        let mut runtime = Runtime::new("/test");
        runtime.load("this.count=0;").unwrap();
        let ast = runtime.record_program(&rec, 3, "side effects", str::to_owned).unwrap().unwrap();
        assert!(runtime.render(&ast).unwrap_err().contains("failed"));
        let ast = runtime.parse_cached("Output().PrintS(this.count);").unwrap();
        assert_eq!(runtime.render(&ast).unwrap(), "1");
    }
    #[test]
    fn compiled_assignment_keeps_rhs_when_host_ignores_property_write() {
        let source = "function f(){return f.value='web';} Output().PrintS(f(),'/',f.value,';');var a=b=3;Output().PrintS(a,'/',b);";
        let mut runtime = Runtime::new("/test");
        assert_eq!(runtime.run(&super::super::parser::parse(source).unwrap()).unwrap(), "web/;3/3");
        let mut runtime = Runtime::new("/test");
        let ast = crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap();
        assert_eq!(runtime.run(&ast).unwrap(), "web/;3/3");
    }
    #[test]
    fn missing_empty_ambiguous_and_broken_attributes_remain_distinct() {
        let mut runtime = Runtime::new("/test");
        assert!(runtime.record_program(&record(None, None, 3), 3, "missing", str::to_owned).unwrap().is_none());
        assert!(runtime.record_program(&record(Some(""), None, 3), 3, "empty", str::to_owned).unwrap().unwrap().is_empty());
        let rec = record(Some("var broken="), None, 3);
        assert!(runtime.record_program(&rec, 3, "syntax", str::to_owned).unwrap_err().contains("KS syntax"));
        let mut fields = record(Some(""), Some(""), 3).fields.to_vec();
        fields.push(fields[0].clone());
        let rec = Record { area: 900, flags: 0, fields: fields.into() };
        assert!(runtime.record_program(&rec, 3, "duplicate", str::to_owned).unwrap_err().contains("ambiguous KS source"));
    }
    #[test]
    fn older_binary_file_encoding_can_carry_executable_ks() {
        let mut rec = record(None, Some("Output().PrintS('legacy');"), 3);
        let mut fields = rec.fields.to_vec();
        if let FieldValue::Binary { kind, file, .. } = &mut fields[0].value {
            *kind = Some(0);
            *file = Some(crate::db::fields::FileMetadata { timestamp: 0, source: vec![], name: vec![] });
        }
        rec.fields = fields.into();
        assert!(rec.code().is_some());
        let mut runtime = Runtime::new("/test");
        let ast = runtime.record_program(&rec, 3, "legacy", str::to_owned).unwrap().unwrap();
        assert_eq!(runtime.render(&ast).unwrap(), "legacy");
        rec.area = 7341;
        assert!(rec.code().is_none(), "a document attachment is not a URL script");
    }
}
