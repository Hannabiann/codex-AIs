//! Script properties belong to a Document handle, not to its persistent OID.
use super::*;

pub(super) fn builtin(key: &str) -> bool {
    matches!(key, "NumDoc" | "Area" | "AreaName" | "Name" | "Base" | "Volume" | "Ver" | "Locked"
        | "Fields" | "UpdateFlag" | "ThereIsFontAttrs" | "inOperUpd" | "Repair"
        | "Attr" | "Next" | "NewField" | "DeleteField" | "Compile" | "Execute" | "TestRead"
        | "Lock" | "Unlock" | "Write" | "Delete" | "SaveTo" | "TextLength")
}
pub(super) fn method(key: &str) -> bool {
    matches!(key, "Fields" | "ThereIsFontAttrs" | "inOperUpd" | "Repair" | "Attr" | "Next" | "NewField" | "DeleteField" | "Compile" | "Execute" | "TestRead"
        | "Lock" | "Unlock" | "Write" | "Delete" | "SaveTo" | "TextLength")
}
pub(super) fn oid(value: &Value) -> Result<u32, Fault> {
    match value { Value::Number(Number::Integer(n)) => Ok(*n as u32),
        _ => Err(Fault::api(7002, "Document OID requires an integer")) }
}

impl Value {
    pub(super) fn document_properties(&self) -> Option<Object> {
        match self {
            Self::Document(_, _, p) => Some(p.clone()),
            Self::EditDocument(d) => Some(d.borrow().properties.clone()),
            Self::TempDocument(d) => Some(d.borrow().properties.clone()),
            _ => None,
        }
    }
    pub(super) fn document_identity(&self) -> Option<(u32, u32)> {
        match self {
            Self::Document(oid, scope, p) => {
                if let Some(Self::EditDocument(d)) = p.borrow().get("\0read_draft") {
                    let d = d.borrow(); return Some((d.scope, d.oid));
                }
                Some((*scope, *oid))
            }
            Self::EditDocument(d) => { let d = d.borrow(); Some((d.scope, d.oid)) }
            Self::TempDocument(d) => {
                let d = d.borrow(); let p = d.properties.borrow();
                if let Some(Self::EditDocument(d)) = p.get("\0read_draft") {
                    let d = d.borrow(); return Some((d.scope, d.oid));
                }
                let scope = match p.get("Base") { Some(Self::Database(b)) => Runtime::db_scope(b).ok()?, _ => 0 };
                Some((scope, p.get("NumDoc").and_then(|v| v.number().ok()).unwrap_or(0.0) as u32))
            }
            _ => None,
        }
    }
}

impl Runtime<'_> {
    pub(super) fn stored_draft(&self, oid: u32, scope: u32, props: Object) -> Result<document_write::Edit, Fault> {
        if let Some(Value::EditDocument(d)) = props.borrow().get("\0read_draft") { return Ok(d.clone()); }
        // An OID identifies persistent data, not an edit buffer. A second
        // Document must not inherit another handle's uncommitted fields.
        let mut draft = document_write::Draft::new(scope, Some(self.read_document(oid, scope)?));
        draft.properties = props.clone();
        draft.set_updated(props.borrow().get("\0updated").is_some_and(Value::truth));
        let d = draft.handle();
        props.borrow_mut().insert("\0read_draft".into(), Value::EditDocument(d.clone()));
        Ok(d)
    }
    pub(super) fn track_document_properties(&self, p: &Object) {
        let mut cells = self.document_cells.borrow_mut();
        if cells.len() % 1024 == 1023 { cells.retain(|p| p.strong_count() != 0); }
        cells.push(Rc::downgrade(p));
    }
    pub(super) fn document(&self, oid: u32, scope: u32) -> Value {
        let p = Rc::new(RefCell::new(HashMap::new()));
        self.track_document_properties(&p);
        Value::Document(oid, scope, p)
    }
    pub(super) fn execute_memory_program(&mut self, code: Option<Vec<u8>>, context: Value) -> Result<Value, Fault> {
        let Some(code) = code else { return Ok(Value::Null); };
        let ast = Rc::new(crate::ks::compiled::parse(&code).map_err(|e| Fault::api(7005, e))?);
        self.execute_in_context(Some(context), |runtime| runtime.list(&ast))
    }
    pub(super) fn temporary_property(&self, doc: Rc<TempDocument>, key: String) -> Result<Value, Fault> {
        let p = doc.borrow().properties.clone();
        // TestRead changes the data held by this handle; it does not replace
        // the handle or its user properties, including self-references.
        let read = p.borrow().get("\0read_draft").cloned();
        if builtin(&key) {
            if let Some(Value::EditDocument(d)) = read { return self.edit_property(d, key); }
            if key == "Name" {
                let d = p.borrow().get("\0scalar_draft").cloned();
                return match d { Some(Value::EditDocument(d)) => self.edit_property(d, key), _ => Ok(Value::Null) };
            }
        }
        let value = p.borrow().get(&key).cloned().unwrap_or(Value::Null);
        Ok(value)
    }
}
