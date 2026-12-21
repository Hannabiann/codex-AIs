//! Script properties belong to a Document handle, not to its persistent OID.
use super::*;
use crate::ks::{host::{Handle, Rows}, shared_cell::SnapshotCell};

// KS properties are local to the executor. The result itself can be shared,
// so a cursor stores a serial instead of a non-Send pointer to a KS object.
// Only the latest row of each live cursor can hold a local document.
#[derive(Default)]
pub(super) struct CursorDocuments {
    rows: HashMap<usize, CursorDocument>,
    admissions: usize,
}
struct CursorDocument {
    owner: std::sync::Weak<SnapshotCell<Rows>>,
    generation: u64,
    props: Object,
}
impl CursorDocuments {
    pub(super) fn live(&self, host: &Handle) -> Option<&Object> {
        if self.rows.is_empty() { return None; }
        let Handle::Rows(rows) = host else { return None };
        let row = self.rows.get(&(Arc::as_ptr(rows) as usize))?;
        (row.generation == rows.inspect(Rows::generation)).then_some(&row.props)
    }
    pub(super) fn edited_row(&self, host: &Handle) -> Option<(u64, Arc<crate::db::fields::Record>)> {
        let Handle::Rows(rows) = host else { return None };
        if self.rows.is_empty() { return None; }
        let row = self.rows.get(&(Arc::as_ptr(rows) as usize))?;
        let props = row.props.borrow();
        let Some(Value::EditDocument(d)) = props.get("\0read_draft") else { return None };
        let record = d.borrow().record();
        Some((row.generation, Arc::new(record)))
    }
    pub(super) fn prune(&mut self) {
        self.rows.retain(|_, row| row.owner.upgrade()
            .is_some_and(|owner| row.generation == owner.inspect(Rows::generation)));
        self.admissions = 0;
    }
    pub(super) fn moved(&mut self, host: &Handle) {
        if let Handle::Rows(rows) = host {
            self.rows.remove(&(Arc::as_ptr(rows) as usize));
        }
    }
}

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
    pub(super) fn document_image(props: &Object) -> Option<Arc<crate::db::fields::Record>> {
        match props.borrow().get("\0record_image") {
            Some(Value::RecordImage(image)) => Some(image.clone()),
            _ => None,
        }
    }
    pub(super) fn handle_record(&self, oid: u32, scope: u32, props: &Object) -> Result<Arc<crate::db::fields::Record>, Fault> {
        if let Some(image) = Self::document_image(props) { return Ok(image); }
        self.read_document(oid, scope).map(Arc::new)
    }
    pub(super) fn handle_metadata(&self, oid: u32, scope: u32, props: &Object) -> Result<crate::db::fields::RecordMetadata, Fault> {
        if let Some(image) = Self::document_image(props) { return Ok(image.as_ref().into()); }
        self.document_metadata(oid, scope)
    }
    pub(super) fn handle_revision(props: &Object) -> Option<u16> {
        match props.borrow().get("\0record_revision") {
            Some(Value::Number(Number::Integer(n))) => u16::try_from(*n).ok(),
            _ => None,
        }
    }
    fn opened_properties(&self, image: Option<Arc<crate::db::fields::Record>>, revision: Option<u16>) -> Object {
        let mut map = HashMap::new();
        if let Some(image) = image {
            map.insert("\0record_image".into(), Value::RecordImage(image));
        }
        if let Some(version) = revision {
            map.insert("\0record_revision".into(), Value::integer(version as i64));
        }
        let p = Rc::new(RefCell::new(map));
        self.track_document_properties(&p);
        p
    }
    pub(super) fn open_document(&self, oid: u32, scope: u32) -> Result<Value, Fault> {
        if let Some(host) = &self.dbhost {
            // A report already has an immutable view. Leave large fields
            // unopened until the first access in that view.
            if scope != 0 || !crate::db::writer::report::active() {
                self.synchronize_shared_database(scope)?;
                let (record, version) = host.borrow().read_versioned(scope, oid)?
                    .ok_or_else(|| Fault::record_not_found(oid))?;
                return Ok(Value::Document(oid, scope, self.opened_properties(Some(Arc::new(record)), version)));
            }
        }
        if self.documents.is_some() || self.dbhost.is_some() {
            self.document_metadata(oid, scope)?;
        }
        Ok(self.document(oid, scope))
    }
    pub(super) fn cursor_document(&mut self, host: &Handle, generation: u64, oid: u32, scope: u32,
        image: Option<Arc<crate::db::fields::Record>>, revision: Option<u16>) -> Value {
        let Handle::Rows(rows) = host else { return self.document(oid, scope); };
        let key = Arc::as_ptr(rows) as usize;
        if let Some(r) = self.row_documents.rows.get(&key) {
            if generation == r.generation {
                return Value::Document(oid, scope, r.props.clone());
            }
        }
        if self.row_documents.admissions >= 128 && self.row_documents.admissions >= self.row_documents.rows.len() / 2 {
            self.row_documents.prune();
        }
        let props = self.opened_properties(image, revision);
        self.row_documents.admissions += 1;
        self.row_documents.rows.insert(key, CursorDocument {
            owner: Arc::downgrade(rows), generation, props: props.clone()
        });
        Value::Document(oid, scope, props)
    }
    pub(super) fn stored_draft(&self, oid: u32, scope: u32, props: Object) -> Result<document_write::Edit, Fault> {
        if let Some(Value::EditDocument(d)) = props.borrow().get("\0read_draft") { return Ok(d.clone()); }
        let record = self.handle_record(oid, scope, &props)?;
        Ok(self.attach_buffer(props, record.as_ref().clone(), scope))
    }
    fn attach_buffer(&self, props: Object, record: crate::db::fields::Record, scope: u32) -> document_write::Edit {
        // An OID identifies persistent data, not an edit buffer. A second
        // Document must not inherit another handle's uncommitted fields.
        let mut draft = document_write::Draft::new(scope, Some(record));
        draft.properties = props.clone();
        draft.revision = Self::handle_revision(&props);
        props.borrow_mut().remove("\0record_revision");
        draft.set_updated(props.borrow().get("\0updated").is_some_and(Value::truth));
        let d = draft.handle();
        props.borrow_mut().remove("\0record_image");
        props.borrow_mut().insert("\0read_draft".into(), Value::EditDocument(d.clone()));
        d
    }
    /// A binary field can be edited in memory through its Stream even when
    /// the document has never been locked. Use this handle's snapshot. Avoid
    /// copying every record traversed by SQL or ordinary attribute lookups.
    pub(super) fn field_of_handle(&self, props: Object, field: Value) -> Value {
        let Value::StoredField(slot) = &field else { return field };
        if !matches!(slot.data().wire_type, 8 | 14)
            || !matches!(slot.data().value, crate::db::fields::Value::Binary { kind, .. } if kind != Some(3)) {
            return field;
        }
        let doc = self.attach_buffer(props, (*slot.record).clone(), slot.scope);
        let epoch = doc.borrow().epoch.clone();
        Value::WritableField(Rc::new(document_write::WritableField {
            identity: std::sync::Arc::new(()), epoch, doc, index: slot.index,
        }))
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
