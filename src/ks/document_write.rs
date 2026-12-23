//! Request-scoped native document edits. Only Write publishes a DB4 transaction.
use super::{document_fields, Fault, InputStream, Object, Runtime, Value};
use crate::db::fields::{Field, FileMetadata, Record, Value as Data};
use std::{cell::RefCell, collections::HashMap, rc::Rc};



pub(super) type Edit = Rc<DraftCell>;

// Called with the sole lock-table entry borrowed, never cloned. Stored
// documents have a properties -> read_draft -> properties cycle. Neither
// that back-reference nor the lock table itself is a live KS handle.
// Document aliases retain properties; editable fields retain the draft.
fn lock_has_owner(doc: &Edit) -> bool {
    if Rc::strong_count(&doc.properties) != 1 || std::sync::Arc::strong_count(&doc.state) != 1 {
        return true;
    }
    let Ok(props) = doc.properties.try_borrow() else { return true };
    let backref = matches!(props.get("\0read_draft"),
        Some(Value::EditDocument(d)) if Rc::ptr_eq(d, doc));
    Rc::strong_count(doc) > 1 + usize::from(backref)
}

impl Runtime<'_> {
    pub(super) fn has_document_locks(&self, scope: u32) -> bool {
        self.document_edits.borrow().iter().any(|(&(db, _), doc)| db == scope && lock_has_owner(doc))
    }
    /// Reap abandoned locks only on contention. A KS function can return
    /// without Unlock, leaving no live reference to its local Document.
    /// Discard its draft without ever publishing uncommitted changes.
    pub(super) fn document_locked_by_other(&self, key: (u32, u32), caller: Option<&Edit>) -> bool {
        let mut edits = self.document_edits.borrow_mut();
        let Some(owner) = edits.get(&key) else { return false };
        if caller.is_some_and(|doc| same(owner, doc)) {
            return false;
        }
        if lock_has_owner(owner) {
            return true;
        }
        owner.borrow_mut().locked = false;
        edits.remove(&key);
        false
    }
}
type Streams = HashMap<usize, std::sync::Arc<crate::ks::shared_cell::Cell<super::StreamData>>>;
#[derive(Debug)]
pub(super) struct DraftState {
    pub(super) revision: Option<u16>,
    pub epoch: std::sync::Arc<()>,
    updated: bool,
    streams: Streams,
    // Timestamp fields in a live KS document retain milliseconds. The
    // stream / DB4 representation stores only hundredths of a second.
    timestamps: HashMap<usize, crate::ks::date::Date>,
    retired: HashMap<usize,(std::sync::Weak<()>,Box<DraftState>)>,
    pub imported: bool,
    pub(super) test_read_failed: bool,
    // Only ReadFromRTF creates this initial text field. Native SaveTo
    // inserts word boundaries without changing the in-memory stream.
    rtf_padding: Option<crate::db::writer::rtf_import::Padding>,
    pub scope: u32,
    pub oid: u32,
    pub area: u16,
    pub locked: bool,
    write_volume: Option<crate::ks::database::Volume>,
    expected: Option<Record>,
    // Slots never move: a deleted field handle cannot start editing another field.
    fields: Vec<Option<Field>>,
    deleted_fields: HashMap<usize, (u16, u16)>,
    compiled_attrs: std::collections::HashSet<u16>,
    // Shared by all field handles of this draft; replacing a link updates
    // its annotation for existing handles without changing the stored OID.
    link_annotations: HashMap<usize, (u32, String)>,
}
#[derive(Debug)]
pub(super) struct Draft {
    pub properties: Object,
    state: DraftState,
}
impl std::ops::Deref for Draft { type Target=DraftState; fn deref(&self)->&DraftState { &self.state } }
impl std::ops::DerefMut for Draft { fn deref_mut(&mut self)->&mut DraftState { &mut self.state } }
#[derive(Debug)]
pub(super) struct DraftCell {
    pub properties: Object,
    pub state: std::sync::Arc<crate::ks::shared_cell::Cell<DraftState>>,
}
pub(super) struct DraftGuard<'a> {
    pub properties: Object,
    state: std::sync::MutexGuard<'a, DraftState>,
}
impl std::ops::Deref for DraftGuard<'_> { type Target=DraftState; fn deref(&self)->&DraftState { &self.state } }
impl std::ops::DerefMut for DraftGuard<'_> { fn deref_mut(&mut self)->&mut DraftState { &mut self.state } }
impl DraftGuard<'_> { pub fn record(&self)->Record { self.state.record() } }
impl DraftCell {
    pub fn try_borrow(&self)->Result<DraftGuard<'_>,()> { Ok(DraftGuard { properties:self.properties.clone(), state:self.state.try_borrow()? }) }
    pub fn borrow(&self)->DraftGuard<'_> { DraftGuard { properties:self.properties.clone(), state:self.state.borrow() } }
    pub fn borrow_mut(&self)->DraftGuard<'_> { self.borrow() }
    pub fn replace(&self, draft: Draft) {
        assert!(Rc::ptr_eq(&self.properties,&draft.properties));
        let mut data=self.state.borrow_mut();
        let mut previous=std::mem::replace(&mut *data,draft.state);
        data.retired=std::mem::take(&mut previous.retired);
        data.retired.retain(|_,(epoch,_)|epoch.strong_count()>0);
        if std::sync::Arc::strong_count(&previous.epoch)>1 {
            // SField owns the old record after TestRead replaces its Document.
            // Keep only generations which still have externally held fields.
            let epoch=std::mem::replace(&mut previous.epoch,std::sync::Arc::new(()));
            data.retired.insert(std::sync::Arc::as_ptr(&epoch) as usize,(std::sync::Arc::downgrade(&epoch),Box::new(previous)));
        }
    }
    pub fn export(&self)->Result<std::sync::Arc<crate::ks::shared_cell::Cell<DraftState>>,Fault> {
        Ok(self.state.clone())
    }
    pub fn import(properties:Object, state:std::sync::Arc<crate::ks::shared_cell::Cell<DraftState>>)->Edit {
        Rc::new(Self {properties,state})
    }
}
pub(super) fn same(a:&Edit,b:&Edit)->bool { std::sync::Arc::ptr_eq(&a.state,&b.state) }
impl Draft {
    pub(super) fn rtf(input: &[u8]) -> Result<Self, Fault> {
        let content = crate::db::writer::rtf_import::read_document(input)
            .map_err(|e| Fault::api(650, e))?;
        let mut doc = Draft::new(0, None);
        doc.area = 0;
        if let Some((value, padding)) = content {
            doc.fields.push(Some(Field { id: 4, wire_type: 4, value }));
            doc.updated = true;
            doc.rtf_padding = padding;
        }
        Ok(doc)
    }
    pub(super) fn new(scope: u32, record: Option<Record>) -> Self {
        Self {
            properties: Rc::new(RefCell::new(HashMap::new())),
            state: DraftState {
            revision: None,
            epoch: std::sync::Arc::new(()),
            streams: HashMap::new(),
            timestamps: HashMap::new(),
            updated: false,
            retired: HashMap::new(),
            imported: false,
            test_read_failed: false,
            rtf_padding: None,
            scope,
            oid: record.as_ref().and_then(|r| r.integer(1024)).unwrap_or(0),
            area: record.as_ref().map_or(u16::MAX, |r| r.area),
            locked: false,
            write_volume: None,
            fields: record
                .as_ref()
                .map(|r| r.fields.iter().cloned().map(Some).collect())
                .unwrap_or_default(),
            expected: record,
            link_annotations: HashMap::new(),
            deleted_fields: HashMap::new(),
            compiled_attrs: Default::default(),
            },
        }
    }
    pub fn handle(self)->Edit { Rc::new(DraftCell { properties:self.properties, state:std::sync::Arc::new(crate::ks::shared_cell::Cell::new(self.state)) }) }
}
impl DraftState {
    pub(super) fn slots(&self) -> impl Iterator<Item = (u16, u16, usize)> + '_ {
        self.fields.iter().enumerate().filter_map(|(index, field)| {
            field.as_ref().map(|f| (f.wire_type, f.id, index))
        })
    }
    pub(super) fn set_identity_link(&mut self, oid: u32) {
        let slot = self.fields.iter().position(|slot| slot.as_ref().is_some_and(|f| f.id == 1024 && f.wire_type == 5));
        if let Some(index) = slot {
            if self.fields[index].as_ref().is_some_and(|f| f.value == Data::Integer(oid)) {return;}
            self.fields[index] = None;
        } else if oid == 0 {
            return;
        }
        if oid != 0 {
            self.fields.push(Some(Field { id: 1024, wire_type: 5, value: Data::Integer(oid) }));
        }
        self.updated = true;
    }
    pub(super) fn is_updated(&self) -> bool {
        self.updated || self.streams.values().any(|s| s.borrow().changed)
    }
    pub(super) fn set_updated(&mut self, value: bool) {
        self.updated = value;
        if !value {
            for stream in self.streams.values() { stream.borrow_mut().changed = false; }
        }
    }
    fn snapshot_record(&self) -> Result<Record,Fault> {
        let mut result = self.record();
        if let Some(padding) = &self.rtf_padding {
            if !self.streams.contains_key(&0) && self.field(0).is_ok() {
                let text = std::sync::Arc::make_mut(&mut result.fields).iter_mut()
                    .find(|f| f.id == 4 && f.wire_type == 4).ok_or("RTF field missing")?;
                padding.apply(&mut text.value)?;
            }
        }
        Ok(result)
    }
    fn record(&self) -> Record {
        let mut record = Record {
            area: self.area,
            flags: 0,
            fields: self
                .fields
                .iter()
                .enumerate()
                .filter_map(|(i, f)| {
                    let mut field = f.clone()?;
                    if let Some(stream) = self.streams.get(&i) {
                        if field.wire_type == 4 {
                            // InputStream caps writes at 16 MiB, below the u32 run length.
                            field.value =
                                crate::db::writer::plain_text(stream.borrow().data.clone())
                                    .expect("bounded text stream");
                        } else if let Data::Binary { data, .. } = &mut field.value {
                            *data = stream.borrow().data.clone();
                        }
                    }
                    Some(field)
                })
                .collect::<Vec<_>>()
                .into(),
        };
        crate::db::writer::canonicalize(&mut record);
        record
    }
    fn field(&self, index: usize) -> Result<&Field, Fault> {
        self.fields
            .get(index)
            .and_then(Option::as_ref)
            .ok_or_else(|| "Document field was deleted".into())
    }
    fn check_lock(&self) -> Result<(), Fault> {
        // A new document is also an in-memory container (e.g. generated KS).
        // Lock is required once it has an identity in a mounted database.
        if self.oid != 0 && !self.locked {
            return Err(Fault::api(658, "Document must be locked before editing"));
        }
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub(super) struct WritableField {
    pub identity: std::sync::Arc<()>,
    pub epoch: std::sync::Arc<()>,
    pub doc: Edit,
    pub index: usize,
}
impl WritableField {
    pub fn kind(&self) -> Result<u16, Fault> {
        let held = self.doc.borrow();
        Ok(self.state(&held)?.field(self.index)?.wire_type)
    }
    fn state<'a>(&self,d:&'a DraftState)->Result<&'a DraftState,Fault> {
        if std::sync::Arc::ptr_eq(&self.epoch,&d.epoch) { return Ok(d); }
        d.retired.get(&(std::sync::Arc::as_ptr(&self.epoch) as usize)).map(|(_,state)|&**state).ok_or_else(||"Document field generation was released".into())
    }
    fn state_mut<'a>(&self,d:&'a mut DraftState)->Result<&'a mut DraftState,Fault> {
        if std::sync::Arc::ptr_eq(&self.epoch,&d.epoch) { return Ok(d); }
        d.retired.get_mut(&(std::sync::Arc::as_ptr(&self.epoch) as usize)).map(|(_,state)|&mut **state).ok_or_else(||"Document field generation was released".into())
    }
    pub fn snapshot(&self) -> Result<document_fields::Field, Fault> {
        let held = self.doc.borrow();
        let d = self.state(&held)?;
        let mut field = d.field(self.index)?.clone();
        if let Some(stream)=d.streams.get(&self.index) {
            if field.wire_type==4 {field.value=crate::db::writer::plain_text(stream.borrow().data.clone()).map_err(Fault::from)?;}
            else if let Data::Binary {data,..}=&mut field.value {*data=stream.borrow().data.clone();}
        }
        let display = match &field.value {
            Data::String(b) => crate::db::decode(b),
            Data::Binary { file: Some(file), .. } => crate::db::decode(&file.name),
            Data::Decimal(d) => super::decimal::Decimal::native_field_text(d)?,
            Data::Integer(n) => d.link_annotations.get(&self.index)
                .filter(|(oid, _)| oid == n).map(|(_, text)| text.clone())
                .unwrap_or_default(),
            Data::Date(d) => format!(
                "{:02}.{:02}.{:4}",
                d[3],
                d[2],
                i16::from_le_bytes([d[0], d[1]])
            ),
            _ => String::new(),
        };
        Ok(document_fields::Field {
            display,
            oid: d.oid,
            scope: d.scope,
            record: std::sync::Arc::new(Record {
                area: d.area,
                flags: 0,
                fields: vec![field].into(),
            }),
            index: 0,
            text_items: Default::default(),
        })
    }
    pub fn value(&self) -> Result<Value, Fault> {
        self.snapshot()?.value()
    }
}
fn integer(v: &Value, max: u32) -> Result<u32, Fault> {
    let n = v.number()?;
    if !n.is_finite() || n.fract() != 0.0 || n < 0.0 || n > max as f64 {
        return Err("invalid document integer".into());
    }
    Ok(n as u32)
}
fn scalar(kind: u16, value: &Value, timestamp: &mut Option<crate::ks::date::Date>) -> Result<Data, Fault> {
    Ok(match kind {
        2 | 3 => Data::String(
            encoding_rs::WINDOWS_1251
                .encode(&value.text())
                .0
                .into_owned(),
        ),
        5 => {
            // Links accept the integer variant (including the signed
            // sentinel -1) or a document. Even a real 1.0 is not a link.
            if let Some((_, oid)) = value.document_identity() {
                Data::Integer(oid)
            } else if let Value::Number(super::Number::Integer(n)) = value {
                if !(i32::MIN as i64..=u32::MAX as i64).contains(n) {
                    return Err(Fault::api(7002, ""));
                }
                Data::Integer(*n as u32)
            } else {
                return Err(Fault::api(7002, ""));
            }
        }
        13 => Data::Decimal(match value {
            Value::Decimal(d) => d.field_bytes().map_err(|_| Fault::api(102, ""))?,
            _ => super::decimal::Decimal::parse(&value.text())?.to_native(),
        }),
        1 | 12 => {
            let date = match value {
                Value::Date(d) => d.borrow(),
                Value::Number(n) => crate::ks::date::Date::from_number(n.as_f64())?,
                v if kind == 12 => crate::ks::date::Date::from_script_text(&v.text())
                    .map_err(|code| Fault::api(code, ""))?,
                v => {
                    // A conversion failure in NewField/Value is catchable
                    // by KS. Keep the date formats accepted by DB import.
                    crate::ks::date::Date::from_field_text(&v.text())
                        .map_err(|code| Fault::api(code, ""))?
                }
            };
            if kind == 1 && date.empty_field {
                return Ok(Data::Date([0; 4]));
            }
            let p = date.parts();
            if !(100..=9999).contains(&p[0]) {
                // Invalid user/form dates are a native script exception; the
                // distribution template catches an absent optional hearing date.
                return Err(Fault::Script(Value::String(
                    "invalid stored calendar date".into(),
                )));
            }
            if kind == 1 {
                let y = (p[0] as i16).to_le_bytes();
                Data::Date([y[0], y[1], (p[1] + 1) as u8, p[2] as u8])
            } else {
                *timestamp = Some(date);
                let y = (p[0] as u16).to_be_bytes();
                Data::Timestamp([
                    y[0],
                    y[1],
                    (p[1] + 1) as u8,
                    p[2] as u8,
                    p[3] as u8,
                    p[4] as u8,
                    p[5] as u8,
                    (p[6] / 10) as u8,
                ])
            }
        }
        _ => {
            return Err(
                format!("Persistent field assignment type {kind} is not implemented").into(),
            )
        }
    })
}
impl Runtime<'_> {
    fn allow_document_write(&self) -> Result<(), Fault> {
        if !self.document_write_allowed {
            return Err(
                "Persistent writes require an authenticated document editing request".into(),
            );
        }
        Ok(())
    }
    pub(super) fn new_edit_document(&self) -> Result<Value, Fault> {
        if !self.document_write_allowed {
            return self.new_report_document();
        }
        self.new_edit_document_in(0)
    }
    pub(super) fn new_edit_document_in(&self, scope: u32) -> Result<Value, Fault> {
        self.synchronize_shared_database(scope)?;
        let draft = Draft::new(scope, None);
        self.track_document_properties(&draft.properties);
        Ok(Value::EditDocument(draft.handle()))
    }
    pub(super) fn assign_stored_area(
        &self,
        oid: u32,
        scope: u32,
        properties: Object,
        value: &Value,
    ) -> Result<(), Fault> {
        self.allow_document_write()?;
        // The native DeleteObject form stages an area-0 overlay before placing
        // a tombstone over a record from a read-only historical volume.
        if integer(value, u16::MAX as u32)? != 0 {
            return Err(
                "Changing a stored document area is only supported for deletion overlays".into(),
            );
        }
        // Stage the tombstone on this instance. Only Lock registers an edit
        // owner; readers of the same OID still see the persistent document.
        self.stored_draft(oid, scope, properties)?.borrow_mut().area = 0;
        Ok(())
    }
    pub(super) fn edit_property(&self, doc: Edit, key: String) -> Result<Value, Fault> {
        let d = doc.borrow();
        if !super::document_instance::builtin(&key) { return Ok(d.properties.borrow().get(&key).cloned().unwrap_or(Value::Null)); }
        Ok(match key.as_str() {
            "NumDoc" => Value::numeric(d.oid as f64),
            "Area" => Value::numeric(d.area as f64),
            "Locked" => Value::Bool(d.locked),
            "Ver" if d.oid == 0 || d.imported => Value::integer(0),
            "Ver" if d.revision.is_some() => Value::numeric(d.revision.unwrap() as f64),
            "Volume" if d.write_volume.is_some() => Value::Volume(d.scope, d.write_volume.clone().unwrap().handle()),
            "Volume" if d.imported => Value::Null,
            "Volume" if d.oid == 0 && !d.test_read_failed => Value::Null,
            "Name" => d
                .record()
                .string(1)
                .map(|b| Value::String(crate::db::decode(b).into()))
                .unwrap_or(Value::Null),
            "Base" => return self.document_base(d.scope),
            "Volume" if d.test_read_failed => {
                self.dbhost.as_ref().ok_or("Document reader missing")?.borrow().volumes(d.scope)?
                    .into_iter().next().map(|v|Value::Volume(d.scope,v.handle())).unwrap_or(Value::Null)
            }
            "AreaName" => {
                let s = self.member(self.database_for(d.scope)?, "Struct".into())?;
                let a = self.member(s, d.area.to_string())?;
                return self.member(a, "Name".into());
            }
            "Lock" | "Unlock" | "Write" | "NewField" | "DeleteField" | "Attr" | "Next"
            | "Compile" | "Execute" | "TestRead" => Value::EditMethod(doc.clone(), key),
            "SaveTo" | "TextLength" => Value::EditMethod(doc.clone(), key),
            "Delete" if d.oid != 0 =>
                Value::DocumentMethod(d.oid, d.scope, key, d.properties.clone()),
            _ if d.oid != 0 && !d.imported => {
                let (oid, scope) = (d.oid, d.scope);
                drop(d);
                return self.member(self.document(oid, scope), key)
            }
            _ => d.properties.borrow().get(&key).cloned().unwrap_or(Value::Null),
        })
    }
    pub(super) fn edit_set(&self, doc: Edit, key: &str, value: Value) -> Result<(), Fault> {
        let mut d = doc.borrow_mut();
        if !matches!(key, "Area" | "AreaName" | "NumDoc") {
            if !super::document_instance::builtin(key) {
                if d.properties.borrow().len() >= 10000 { return Err("Document member limit".into()); }
                d.properties.borrow_mut().insert(key.into(), value);
            }
            return Ok(());
        }
        if key == "NumDoc" {
            if d.locked { return Err(Fault::api(610, "Document is locked")); }
            d.oid = super::document_instance::oid(&value)?;
            d.revision = None;
            let oid = d.oid;
            d.set_identity_link(oid);
            return Ok(());
        }
        if d.oid != 0 || d.locked { return Err("A stored document's area cannot be changed".into()); }
        let area = match key {
            "Area" => integer(&value, u16::MAX as u32)? as u16,
            "AreaName" => {
                self.dbhost
                    .as_ref()
                    .ok_or("Document schema missing")?
                    .borrow()
                    .schema(d.scope)?
                    .area(&value.text())
                    .ok_or("Unknown document area")?
                    .id
            }
            _ => return Err(format!("Unsupported document assignment: {key}").into()),
        };
        if !self
            .dbhost
            .as_ref()
            .ok_or("Document schema missing")?
            .borrow()
            .schema(d.scope)?
            .areas
            .contains_key(&area)
        {
            return Err("Unknown document area".into());
        }
        d.area = area;
        Ok(())
    }
    pub(super) fn writable_set(
        &self,
        field: Rc<WritableField>,
        key: &str,
        value: Value,
    ) -> Result<(), Fault> {
        if matches!(key,"FileName"|"FileDate") {
            let mut held=field.doc.borrow_mut();let doc=field.state_mut(&mut held)?;doc.check_lock()?;
            let Data::Binary {kind,file,..}=&mut doc.fields[field.index].as_mut().ok_or("field removed")?.value else {return Err("File metadata requires a binary field".into());};
            let mut metadata=file.clone().unwrap_or(FileMetadata {timestamp:0,source:vec![],name:vec![]});
            if key=="FileName" {
                let text=value.text();let (name,_,bad)=encoding_rs::WINDOWS_1251.encode(&text);
                if bad || name.len()>u16::MAX as usize {return Err("Invalid binary filename".into());}
                metadata.name=name.into_owned();
            } else if matches!(value,Value::Null) {metadata.timestamp=0;}
            else {
                let Value::Date(date)=value else {return Err("FileDate requires a Date".into());};
                let p=date.borrow().parts();if !(1980..=2107).contains(&p[0]) {return Err("FileDate outside DOS timestamp range".into());}
                metadata.timestamp=((p[0]-1980) as u32)<<25 | ((p[1]+1) as u32)<<21 | (p[2] as u32)<<16 | (p[3] as u32)<<11 | (p[4] as u32)<<5 | (p[5] as u32/2);
            }
            if *kind != Some(0) || file.as_ref() != Some(&metadata) {
                *kind = Some(0);
                *file = Some(metadata);
                doc.updated = true;
            }
            return Ok(());
        }
        if !matches!(key, "Value" | "Link") {
            return Err(format!("Unsupported writable field property {key}").into());
        }
        let held = field.doc.borrow();
        let d = field.state(&held)?;
        d.check_lock()?;
        let old = d.field(field.index)?;
        if old.id == 1024 {
            return Err("Document identity is immutable".into());
        }
        let kind = old.wire_type;
        if key == "Link" && kind != 5 {
            return Err(Fault::api(7010, "Unknown method"));
        }
        let scope = d.scope;
        drop(held);
        let mut timestamp = None;
        let data = scalar(kind, &value, &mut timestamp)?;
        let annotation = self.writable_annotation(&data, scope)?;
        let mut held = field.doc.borrow_mut();
        let d = field.state_mut(&mut held)?;
        let changed = d.field(field.index)?.value != data;
        if changed {
            d.fields[field.index].as_mut().unwrap().value = data;
        }
        if let Some(date) = timestamp {
            d.timestamps.insert(field.index, date);
        } else if changed || kind == 5 {
            d.updated = true;
        }
        d.link_annotations.remove(&field.index);
        if let Some(annotation) = annotation { d.link_annotations.insert(field.index, annotation); }
        Ok(())
    }
    fn writable_annotation(&self, data: &Data, scope: u32) -> Result<Option<(u32, String)>, Fault> {
        let Data::Integer(oid) = data else { return Ok(None); };
        Ok(self.link_annotation(scope, *oid)?.map(|text| (*oid, text)))
    }
    fn writable_stream_handle(&self,_field:&WritableField,core:std::sync::Arc<crate::ks::shared_cell::Cell<super::StreamData>>)->Result<Value,Fault> {
        {let mut data=core.borrow_mut();data.native_memory=true;data.position=0;data.copied_write_end=None;}
        Ok(InputStream::from_core(core))
    }
    pub(super) fn writable_property(
        &self,
        field: Rc<WritableField>,
        key: String,
    ) -> Result<Value, Fault> {
        if key == "Stream" {
            let mut held = field.doc.borrow_mut();
            let d=field.state_mut(&mut held)?;
            // Each property access returns a fresh handle to the field's
            // in-memory buffer, even after Unlock. Write() independently checks
            // the lock, the request capability and the on-disk revision.
            let stream = if let Some(core) = d.streams.get(&field.index) {
                if !matches!(d.field(field.index)?.wire_type, 8 | 14) {
                    return Ok(Value::Null);
                }
                core.clone()
            } else {
                let Data::Binary { data, kind, .. } = &d.field(field.index)?.value else {
                    return Ok(Value::Null);
                };
                if *kind == Some(3) {
                    return Ok(Value::Null);
                }
                let Value::ReadStream(s) = InputStream::value(data) else { unreachable!() };
                d.streams.insert(field.index, s.core.clone());
                s.core.clone()
            };
            drop(held);
            return self.writable_stream_handle(&field,stream);
        }
        if key == "Value" {
            let held = field.doc.borrow();
            let state = field.state(&held)?;
            if let Some(date) = state.timestamps.get(&field.index) {
                return Ok(Value::Date(date.handle()));
            }
        }
        self.member(Value::StoredField(std::sync::Arc::new(field.snapshot()?)), key)
    }
    pub(super) fn writable_insert_text(
        &self,
        receiver: Option<Value>,
        args: &[Value],
    ) -> Result<Value, Fault> {
        let Some(Value::WritableField(field)) = receiver else {
            return Err("InsertText requires a writable field".into());
        };
        if !args.is_empty() {
            return Err("field.InsertText currently expects no arguments".into());
        }
        let mut held = field.doc.borrow_mut();
        let d=field.state_mut(&mut held)?;
        d.check_lock()?;
        let empty = match &d.field(field.index)?.value {
            Data::Text(v) => v.is_empty(),
            Data::TextWithMetadata { data, .. } => data.is_empty(),
            _ => false,
        };
        if !empty || d.streams.contains_key(&field.index) {
            return Err("InsertText requires an empty text field".into());
        }
        let Value::ReadStream(stream) = InputStream::value(&[]) else {
            unreachable!()
        };
        d.streams.insert(field.index, stream.core.clone());
        drop(held);
        let stream=self.writable_stream_handle(&field,stream.core.clone())?;
        Ok(Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from(
            [("Text".into(), stream)],
        )))))
    }
    pub(super) fn writable_from_stream(
        &self,
        receiver: Option<Value>,
        args: &[Value],
    ) -> Result<Value, Fault> {
        let Some(Value::WritableField(field)) = receiver else {
            return Err("FromStream requires a writable field".into());
        };
        let Some(Value::ReadStream(source)) = args.first() else {
            return Err("FromStream expects a readable text stream".into());
        };
        let rtf = args.get(1).is_some_and(|v| v.text().eq_ignore_ascii_case("RTF"));
        if args.len()!=1 && !(rtf && matches!(args.len(),2|5)) {return Err("Unsupported FromStream format or arguments".into());}
        let mut held = field.doc.borrow_mut();
        let doc=field.state_mut(&mut held)?;
        doc.check_lock()?;
        if doc.field(field.index)?.wire_type != 4 {
            return Err("FromStream requires an editable text field".into());
        }
        let mut source = source.borrow_mut();
        if source.closed { return Err("stream closed".into()); }
        let bytes = source.data.get(source.position..).ok_or("invalid stream position")?;
        if bytes.len() > 16 * 1024 * 1024 { return Err("text stream size limit".into()); }
        let text = if rtf { crate::db::writer::rtf_import::parse(bytes)? }
            else { crate::db::writer::plain_text(bytes.to_vec())? };
        doc.streams.remove(&field.index);
        if field.index == 0 { doc.rtf_padding = None; }
        if doc.field(field.index)?.value != text {
            doc.fields[field.index].as_mut().unwrap().value = text;
            doc.updated = true;
        }
        source.position = source.data.len();
        Ok(Value::Null)
    }
    pub(super) fn edit_call(
        &mut self,
        doc: Edit,
        method: &str,
        args: &[Value],
    ) -> Result<Value, Fault> {
        if method == "TextLength" {
            return Self::record_text_length(&doc.borrow().record());
        }
        if method == "SaveTo" {
            let (oid, record) = { let d = doc.borrow(); (d.oid, d.snapshot_record()?) };
            return self.save_kod_document(oid, &record, args);
        }
        if method == "Attr" || method == "Next" {
            return self.edit_attr(doc, method, args);
        }
        if method == "TestRead" {
            let oid = super::document_instance::oid(args.first().unwrap_or(&Value::Null))?;
            let scope = {
                let d = doc.borrow();
                if d.locked || d.imported { return Err(Fault::api(610, "TestRead requires an unlocked document")); }
                d.scope
            };
            crate::execution::check()?;
            let record = self.dbhost.as_ref().ok_or("Document reader missing")?.borrow().read_versioned(scope, oid);
            crate::execution::check()?;
            return match record {
                Ok(Some((record, revision))) => {
                    let mut draft = Draft::new(scope, Some(record));
                    draft.properties = doc.borrow().properties.clone();
                    draft.revision = revision;
                    doc.replace(draft);
                    Ok(Value::numeric(0.0))
                }
                Ok(None) | Err(_) => {
                    // Native clears the record identity, keeping script properties.
                    let mut d = Draft::new(scope, None);
                    d.properties = doc.borrow().properties.clone();
                    d.test_read_failed = true;
                    doc.replace(d);
                    Ok(Value::numeric(-1.0))
                }
            };
        }
        if doc.borrow().test_read_failed {
            return Err("Cannot edit an unreadable document; partial-record recovery is not supported".into());
        }
        if matches!(method, "Unlock" | "Write") && !args.is_empty() {
            return Err("Document lock/write expects no arguments".into());
        }
        if method == "Lock" {
            let selected = match args {
                [] => None,
                [Value::Volume(scope, volume)] => Some((*scope, volume.clone())),
                _ => return Err(Fault::api(7002, "Type mismatch")),
            };
            let mut d = doc.borrow_mut();
            if d.locked {
                return Ok(Value::Bool(true));
            }
            // A manually assigned OID does not supply a storage area.
            if d.area == u16::MAX && d.expected.is_none() && !d.imported {
                return Err(Fault::api(695, "No writable volume for this document area"));
            }
            if let Some((scope, volume)) = selected {
                if !d.imported {
                    return Err("Explicit volume selection currently requires a document read from a stream".into());
                }
                if !self.dbhost.as_ref().ok_or("Document writer missing")?.borrow().volume_writable(scope, volume.id)? {
                    return Err(Fault::api(695, "Volume is read-only"));
                }
                d.scope = scope;
                d.write_volume = Some(volume);
            } else if d.imported && d.write_volume.is_none() {
                d.write_volume = Some(self.dbhost.as_ref().ok_or("Document writer missing")?.borrow().write_volume(d.scope, d.area)?);
            }
            if d.oid == 0 {
                if !self.receipt_queue(d.scope, d.area) {
                    self.allow_document_write()?;
                }
                let oid = self
                    .dbhost
                    .as_ref()
                    .ok_or("Document writer missing")?
                    .borrow_mut()
                    .reserve_document(d.scope, d.area)?;
                d.oid = oid;
                d.fields.push(Some(Field {
                    id: 1024,
                    wire_type: 5,
                    value: Data::Integer(oid),
                }));
            } else if let Some(expected) = d.expected.as_ref().filter(|_| !d.imported) {
                let current = self.dbhost.as_ref().ok_or("Document reader missing")?
                    .borrow().read_versioned(d.scope, d.oid)?;
                let Some((current, revision)) = current else {
                    return Err(Fault::record_not_found(d.oid));
                };
                // Lock on a read-only handle promotes the current persistent
                // edition to an edit buffer. Never turn a dirty stale draft
                // into a blind overwrite or discard a deletion overlay.
                if current != *expected {
                    if d.is_updated() || d.area != expected.area || d.oid != expected.integer(1024).unwrap_or(0)
                        || current.area != expected.area {
                        return Err("Документ изменён. Откройте актуальную редакцию.".into());
                    }
                    let mut fresh = Draft::new(d.scope, Some(current));
                    fresh.properties = d.properties.clone();
                    fresh.revision = revision;
                    drop(d);
                    doc.replace(fresh);
                    d = doc.borrow_mut();
                } else {
                    d.revision = revision;
                }
            }
            if self.document_locked_by_other((d.scope, d.oid), Some(&doc)) {
                return Err(Fault::api(610, "Object is locked"));
            }
            self.document_edits
                .borrow_mut()
                .insert((d.scope, d.oid), doc.clone());
            d.locked = true;
            return Ok(Value::Bool(true));
        }
        if method == "Unlock" {
            let mut d = doc.borrow_mut();
            d.locked = false;
            let mut edits = self.document_edits.borrow_mut();
            if edits
                .get(&(d.scope, d.oid))
                .is_some_and(|other| same(other, &doc))
            {
                edits.remove(&(d.scope, d.oid));
            }
            return Ok(Value::Bool(true));
        }
        if method == "Write" {
            let mut d = doc.borrow_mut();
            if !d.locked || d.oid == 0 {
                return Err(Fault::api(658, ""));
            }
            d.check_lock()?;
            let mut record = d.snapshot_record()?;
            // A KS memory stream can carry repeated self-links. DB4 must
            // receive one valid identity even after multiple stream hops.
            if d.imported {
                crate::db::writer::kod::normalize_identity(&mut record, d.oid)?;
            }
            // A read-only KS request can unconditionally close a locked edit
            // with Write() even if its loop over submitted items was empty.
            // No I/O or permission change for an identical existing record.
            // New, imported, redirected and receipt writes still use all
            // original checks. Never compare just the fields shown in HTML.
            if !self.document_write_allowed
                && self.receipt_target.is_none()
                && !d.imported && !d.test_read_failed && d.write_volume.is_none()
                && record.integer(1024) == Some(d.oid)
                && d.expected.as_ref() == Some(&record)
            {
                return Ok(Value::Bool(true));
            }
            if let Some((area, oid)) = self.receipt_target {
                let correct_target = d.oid == oid && d.area == area && !d.imported
                    && (area != 7367 || d.scope == 0)
                    && d.write_volume.is_none()
                    && d.expected.as_ref().is_some_and(|r| {
                        r.integer(1024) == Some(oid) && r.area == area
                            && (area != 7367 || r.string(43) == Some(b"55"))
                    });
                if !correct_target && (d.imported || d.write_volume.is_some()
                    || !self.receipt_related_write(d.scope, d.oid, d.expected.as_ref(), &record)) {
                    return Err("Status receipt does not match the electronic letter or execution document".into());
                }
            } else if !self.document_write_allowed && !self.check_archive_write(
                d.scope, d.oid, d.expected.as_ref(), &record,
                d.imported || d.test_read_failed || d.write_volume.is_some(),
            )? {
                self.allow_document_write()?;
            }
            let mut host = self.dbhost.as_ref().ok_or("Document writer missing")?.borrow_mut();
            if let Some(volume) = &d.write_volume {
                // Name lookup/replacement belongs to KS. Write addresses only
                // this OID in the explicitly selected, writable native volume.
                if let Some(zip) = &self.package_import {
                    zip.ensure_write(d.scope, d.oid, d.area, volume.id)?;
                }
                host.import_case_document(d.scope, volume.id, &record)?;
                if let Some(zip) = &mut self.package_import {
                    zip.saved(d.oid);
                }
            } else {
                host.write_document(d.scope, &record, d.expected.as_ref())?;
            }
            self.receipt_wrote(d.scope, d.oid);
            d.expected = Some(record);
            d.revision = None;
            // Write changes the persistent version. UpdateFlag belongs to
            // this handle and survives Write/Unlock until cleared explicitly.
            return Ok(Value::Bool(true));
        }
        if method == "Compile" || method == "Execute" {
            if args.is_empty() || args.len() > 2 {
                return Err("temporary document method arguments".into());
            }
            if method == "Compile" { doc.borrow().check_lock()?; }
            let id = {
                let d = doc.borrow();
                if matches!(args[0], Value::Number(_)) {
                    integer(&args[0], u16::MAX as u32)? as u16
                } else { match self.field_definition(d.scope, d.area, &args[0])? {
                    Some((id, _)) => id,
                    None if method == "Compile" => return Ok(Value::Bool(false)),
                    None => return Err("temporary script field missing".into()),
                } }
            };
            if method == "Execute" {
                let (oid, scope, changed) = {
                    let d = doc.borrow();
                    (d.oid, d.scope, !d.compiled_attrs.contains(&id) && d.expected.as_ref().is_some_and(|r| r.integer(1024) != Some(d.oid)))
                };
                if changed {
                    if oid == 0 { return Err(Fault::api(603, "Document not found")); }
                    return self.execute_document(oid, scope, id, Some(args.get(1).cloned().unwrap_or(Value::EditDocument(doc))));
                }
                let code = doc.borrow().fields.iter().flatten().find_map(|f| f.compiled_code(id)).map(<[u8]>::to_vec);
                return self.execute_memory_program(code, args.get(1).cloned().unwrap_or(Value::EditDocument(doc)));
            }
            let source = {
                let d = doc.borrow();
                let Some(index) = d
                    .fields
                    .iter()
                    .position(|f| {
                        f.as_ref()
                            .is_some_and(|f| f.id == id && f.wire_type == 4)
                    })
                else { return Ok(Value::Bool(false)); };
                if let Some(stream) = d.streams.get(&index) {
                    let stream = stream.borrow();
                    if stream.charset == "utf-8" { std::str::from_utf8(&stream.data).map_err(|_| "invalid UTF-8 script")?.to_owned() }
                    else { crate::db::decode(&stream.data) }
                } else { crate::db::decode(crate::document::bytes(d.field(index)?)?) }
            };
            // Missing source is a native no-op, preserving bytecode-only forms.
            // Invalid source, unlike absent source, invalidates the old code.
            {
                let mut d = doc.borrow_mut();
                d.compiled_attrs.insert(id);
                let indices = d.fields.iter().enumerate().filter_map(|(i, f)|
                    f.as_ref().and_then(|f| f.compiled_code(id)).map(|_| i)).collect::<Vec<_>>();
                for i in indices { d.fields[i] = None; d.streams.remove(&i); }
            }
            let code = crate::ks::compiler::compile(&source).map_err(|e| Fault::api(7005, e))?;
            doc.borrow_mut().updated = true;
            doc.borrow_mut().fields.push(Some(Field { id, wire_type: 8,
                value: Data::Binary { data: code, kind: Some(id), file: None } }));
            return Ok(Value::Bool(true));
        }
        if method == "NewField" {
            if !(1..=3).contains(&args.len()) {
                return Err("NewField expects attribute[, value[, nativeType]]".into());
            }
            let d = doc.borrow();
            d.check_lock()?;
            if d.fields.len() >= u16::MAX as usize {
                return Err("Document field limit".into());
            }
            let (id, mut kind) = self.new_field_definition(d.scope, d.area, args)?;
            // Detached report containers can hold the identity attribute as
            // data. Keep the existing guard on every path that can publish it.
            if id == 1024 && (self.document_write_allowed || d.oid != 0) {
                return Err("Document identity is immutable".into());
            }
            if let Some(explicit)=args.get(2).filter(|v|!matches!(v,Value::Null)) {
                kind=integer(explicit,u16::MAX as u32)? as u16;
                if !matches!(kind,1|2|3|4|5|8|12|13|14) {return Err("Unsupported explicit NewField type".into());}
            }
            let scope = d.scope;
            drop(d);
            let mut timestamp = None;
            let supplied = args.get(1).filter(|v| {
                !matches!(v, Value::Null) || (kind == 5 && args.len() == 3)
            });
            // Native NewField creates the slot before converting its value.
            // A caught conversion error leaves the initial field in Fields.
            let initial = |timestamp: &mut Option<crate::ks::date::Date>| -> Result<Data, Fault> {
                Ok(match kind {
                    2 | 3 => Data::String(vec![]),
                    5 => Data::Integer(0),
                    4 => Data::Text(vec![]),
                    1 => Data::Date([0; 4]),
                    12 => {
                        let now = crate::ks::date::Date::now()?;
                        scalar(kind, &Value::Date(now.handle()), timestamp)?
                    }
                    13 => Data::Decimal(super::decimal::Decimal::parse("0")?.to_native()),
                    8 | 14 => Data::Binary {
                        data: vec![],
                        kind: Some(0),
                        file: Some(FileMetadata {
                            timestamp: 0,
                            source: vec![],
                            name: vec![],
                        }),
                    },
                    _ => return Err(format!("NewField type {kind} needs a value").into()),
                })
            };
            let (value, error) = match supplied {
                Some(v) => match scalar(kind, v, &mut timestamp) {
                    Ok(data) => (data, None),
                    Err(e @ Fault::Script(Value::ApiException(786 | 787 | 7002, _)))
                        if matches!(kind, 1 | 5 | 12) => (initial(&mut timestamp)?, Some(e)),
                    Err(e) => return Err(e),
                },
                None => (initial(&mut timestamp)?, None),
            };
            let annotation = self.writable_annotation(&value, scope)?;
            let mut d = doc.borrow_mut();
            let index = d.fields.len();
            d.updated = true;
            d.fields.push(Some(Field {
                id,
                wire_type: kind,
                value,
            }));
            if let Some(date) = timestamp { d.timestamps.insert(index, date); }
            if let Some(e) = error { return Err(e); }
            if let Some(annotation) = annotation { d.link_annotations.insert(index, annotation); }
            return Ok(Value::WritableField(Rc::new(WritableField { identity:std::sync::Arc::new(()),
                epoch: d.epoch.clone(),
                doc: doc.clone(),
                index,
            })));
        }
        if method == "DeleteField" {
            doc.borrow().check_lock()?;
            let [Value::WritableField(field)] = args else {
                return Err("DeleteField expects a writable field".into());
            };
            if !same(&doc, &field.doc) {
                return Err("Field belongs to another document".into());
            }
            let mut d = doc.borrow_mut();
            d.check_lock()?;
            if !std::sync::Arc::ptr_eq(&field.epoch, &d.epoch) {
                return Err(Fault::api(7002, "Field belongs to a previous document"));
            }
            if d.field(field.index)?.id == 1024 {
                return Err("Document identity is immutable".into());
            }
            let old = d.field(field.index)?;
            let identity = (old.id, old.wire_type);
            d.updated = true;
            d.deleted_fields.insert(field.index, identity);
            d.fields[field.index] = None;
            d.streams.remove(&field.index);
            d.timestamps.remove(&field.index);
            d.link_annotations.remove(&field.index);
            return Ok(Value::Bool(true));
        }
        Err(format!("Unsupported persistent document method {method}").into())
    }
    pub(super) fn draft_slot(&self, doc: &Edit, index: usize, check: bool) -> Result<Value, Fault> {
        let (epoch, scope, target) = {
            let d = doc.borrow();
            let field = d.field(index)?;
            let target = match &field.value {
                Data::Integer(oid) => Some(*oid),
                Data::Date(bytes) if check && *bytes == [0; 4] => return Ok(Value::Null),
                _ => None,
            };
            (d.epoch.clone(), d.scope, target)
        };
        // Do not hold a draft borrow while resolving a link to itself.
        if let Some(oid) = target {
            match self.link_annotation(scope, oid)? {
                Some(name) => { doc.borrow_mut().link_annotations.insert(index, (oid, name)); }
                None => {
                    doc.borrow_mut().link_annotations.remove(&index);
                    if check { return Ok(Value::Null); }
                }
            }
        }
        Ok(Value::WritableField(Rc::new(WritableField {
            identity: std::sync::Arc::new(()), epoch, doc: doc.clone(), index,
        })))
    }
    pub(super) fn edit_attr(
        &self,
        doc: Edit,
        method: &str,
        args: &[Value],
    ) -> Result<Value, Fault> {
        let d = doc.borrow();
        if method == "Attr" && d.fields.iter().all(Option::is_none) { return Ok(Value::Null); }
        let (attr, kind, start, check) = if method == "Next" {
            let Some(Value::WritableField(f)) = document_fields::next_arg(args)? else { return Ok(Value::Null); };
            if !same(&doc, &f.doc) || !std::sync::Arc::ptr_eq(&f.epoch, &d.epoch) {
                return Ok(Value::Null);
            }
            let index = f.index;
            let Ok(field) = d.field(index) else { return Ok(Value::Null); };
            (field.id, field.wire_type, index + 1, !matches!(args.get(1), Some(Value::Bool(false))))
        } else {
            if args.is_empty() || args.len() > 3 {
                return Err("Document.Attr expects attribute[, checkLinks[, type]]".into());
            }
            let definition = self.field_definition(d.scope, d.area, &args[0])?;
            let attr = match (&args[0], definition) {
                (Value::String(_), Some((id, _))) => id,
                (Value::String(_), None) => return Ok(Value::Null),
                (v, _) => integer(v, 65535)? as u16,
            };
            let kind = if let Some(v) = args.get(2) {
                integer(v, 65535)? as u16
            } else if let Some((_, k)) = definition {
                k
            } else if attr == 1100 {
                5
            } else {
                return Ok(Value::Null);
            };
            (attr, kind, 0, args.get(1).map_or(true, Value::truth))
        };
        // Resolve one candidate at a time. In particular do not deep-copy
        // every binary payload when the caller only asks for the first one.
        let end = d.fields.len();
        drop(d);
        for index in start..end {
            if !doc.borrow().fields[index].as_ref().is_some_and(|f| f.id == attr && f.wire_type == kind) {
                continue;
            }
            let value = self.draft_slot(&doc, index, check)?;
            if !matches!(value, Value::Null) { return Ok(value); }
        }
        Ok(Value::Null)
    }
}
