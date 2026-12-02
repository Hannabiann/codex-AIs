//! Request-scoped native document edits. Only Write publishes a DB4 transaction.
use super::{document_fields, Fault, InputStream, Object, Runtime, Value};
use crate::db::fields::{Field, FileMetadata, Record, Value as Data};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

#[cfg(test)]
mod test_read_tests {
    use super::*;
    use crate::ks::database::{DatabaseHost, Volume};
    struct Reader;
    #[test]
    fn field_streams_keep_old_generation_and_new_interface_options() {
        for compiled in [false,true] {
            let mut runtime=Runtime::new("/test").with_database_host(Reader);
            let source="var d=new Document(Base);d.Area=7341;var text=d.NewField(3,null,4);var f=d.NewField(3,null,8);var a=f.Stream;a.Escape='one';a.escapeStr='<';a.PrintS('old');var b=f.Stream;Output().PrintS(a===b,'/',a.read(1),'/',b.read(1),'/',b.Escape,'/',b.escapeStr,';');d.TestRead(1);text.InsertText().Text.PrintS('detached');Output().PrintS(text.TextLength(),'/',f.Stream.read(3),'/',d.Name);";
            let ast=if compiled {crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()}else{crate::ks::parser::parse(source).unwrap()};
            assert_eq!(runtime.render(&ast).unwrap(),"False/o/l//;8/old/readable");
        }
    }
    #[test]
    fn fields_keep_old_record_after_test_read_and_release_retired_generations() {
        let mut runtime=Runtime::new("/test").with_database_host(Reader);
        let Value::EditDocument(doc)=runtime.new_edit_document_in(0).unwrap() else {unreachable!()};
        runtime.edit_set(doc.clone(),"Area",Value::integer(7341)).unwrap();
        let Value::WritableField(field)=runtime.edit_call(doc.clone(),"NewField",&[Value::integer(4),Value::String("old".into())]).unwrap() else {unreachable!()};
        runtime.edit_call(doc.clone(),"TestRead",&[Value::integer(1)]).unwrap();
        assert_eq!(field.value().unwrap().text(),"old");
        runtime.writable_set(field.clone(),"Value",Value::WritableField(field.clone())).unwrap();
        runtime.writable_set(field.clone(),"Value",Value::String("detached".into())).unwrap();
        assert_eq!(field.value().unwrap().text(),"detached");
        assert_eq!(runtime.edit_property(doc.clone(),"Name".into()).unwrap().text(),"readable");
        assert_eq!(doc.borrow().retired.len(),1);
        drop(field);
        runtime.edit_call(doc.clone(),"TestRead",&[Value::integer(1)]).unwrap();
        assert!(doc.borrow().retired.is_empty());
    }
    #[test]
    fn writable_field_aliases_keep_annotations_separate_from_stored_links() {
        for compiled in [false, true] {
            let mut runtime = Runtime::new("/test").with_database_host(Reader);
            runtime.document_write_allowed = true;
            let record = Record { area: 42, flags: 0, fields: vec![
                Field { id: 23, wire_type: 5, value: Data::Integer(1) },
            ].into() };
            let doc = Draft::new(7, Some(record)).handle();
            let field = Rc::new(WritableField { identity:std::sync::Arc::new(()), epoch:doc.borrow().epoch.clone(), doc: doc.clone(), index: 0 });
            runtime.writable_set(field.clone(), "Value", Value::numeric(1.0)).unwrap();
            runtime.scopes[0].borrow_mut().insert("f".into(), Value::WritableField(field.clone()));
            runtime.scopes[0].borrow_mut().insert("g".into(), Value::WritableField(Rc::new(
                WritableField { identity:std::sync::Arc::new(()), epoch:doc.borrow().epoch.clone(), doc: doc.clone(), index: 0 }
            )));
            let source = "Output().PrintS(f,'|',f.Value,'|',f===f,'|',f===g,'|',f==g,'|',f==1);f.Value=2;Output().PrintS('|',g,'|',g.Value,'|',f==g);";
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
            } else { crate::ks::parser::parse(source).unwrap() };
            runtime.list(&ast).unwrap();
            assert_eq!(runtime.output, "readable|1|True|False|True|False|2|2|True");
            assert_eq!(doc.borrow().record().integer(23), Some(2));
            // A damaged target is not treated as a missing annotation, and a
            // failed assignment leaves the previous link unchanged.
            assert!(runtime.writable_set(field, "Value", Value::numeric(3.0)).is_err());
            assert_eq!(doc.borrow().record().integer(23), Some(2));
        }
    }
    #[test]
    fn exchange_binary_metadata_roundtrips_dos_time_and_filename() {
        let mut runtime=Runtime::new("/test");runtime.document_write_allowed=true;
        let record=Record {area:42,flags:0,fields:vec![Field {id:3,wire_type:14,value:Data::Binary {data:vec![1,2],kind:None,file:None}}].into()};
        let doc=Draft::new(0,Some(record)).handle();doc.borrow_mut().locked=true;doc.borrow_mut().oid=1;
        let field=Rc::new(WritableField { identity:std::sync::Arc::new(()),epoch:doc.borrow().epoch.clone(),doc:doc.clone(),index:0});
        let date=crate::ks::date::Date::from_parts([2027,11,30,13,42,18,0]).unwrap();
        runtime.writable_set(field.clone(),"FileDate",Value::Date(date.handle())).unwrap();
        runtime.writable_set(field.clone(),"FileName",Value::String("определение.rtf".into())).unwrap();
        let restored=runtime.writable_property(field.clone(),"FileDate".into()).unwrap();
        let Value::Date(restored)=restored else {panic!()};
        assert_eq!(restored.borrow().parts(),[2027,11,30,13,42,18,0]);
        assert_eq!(runtime.writable_property(field.clone(),"FileName".into()).unwrap().text(),"определение.rtf");
        assert_eq!(field.snapshot().unwrap().display, "определение.rtf");
        assert_eq!(crate::document::bytes(&field.snapshot().unwrap().record.fields[0]).unwrap(),[1,2]);
        doc.borrow_mut().locked=false;
        assert!(runtime.writable_set(field,"FileName",Value::Null).is_err());
    }
    impl DatabaseHost for Reader {
        fn create(&mut self)->Result<u32,String>{unreachable!()}
        fn open(&mut self,_:u32,_:&str,_:&[bool])->Result<Volume,crate::ks::runtime::OpenError>{unreachable!()}
        fn remove(&mut self,_:u32,_:u32)->Result<(),String>{unreachable!()}
        fn volumes(&self,_:u32)->Result<Vec<Volume>,String>{Ok(vec![])}
        fn schema(&self,_:u32)->Result<crate::db::schema::Schema,String>{
            use crate::db::schema::{Schema, Area, Field};
            Ok(Schema { areas: [(7341, Area { id:7341, flags:0, name:"Documents".into(), fields:
                [(4,2,"Title"),(23,5,"Case"),(3,4,"Text")].into_iter().map(|(id,kind,name)|
                    (id,Field {id,kind,flags:0,reference:0,name:name.into()})).collect()
            })].into() })
        }
        fn attribute(&self,_:u32,_:u32,_:&str)->Result<u16,String>{unreachable!()}
        fn query(&self,_:u32,_:&str)->Result<Vec<u32>,String>{unreachable!()}
        fn read(&self,scope:u32,oid:u32)->Result<Option<Record>,String>{
            assert!(scope == 7 || scope == 0);
            match oid {
                1=>Ok(Some(Record {area:42,flags:0,fields:vec![Field {id:1024,wire_type:5,value:Data::Integer(1)},Field {id:1,wire_type:2,value:Data::String(b"readable".to_vec())}].into()})),
                2=>Ok(None),
                _=>Err("damaged field data".into()),
            }
        }
    }
    #[test]
    fn detached_script_compiles_and_executes_without_granting_db_write_access() {
        for compiled in [false, true] {
            let mut runtime = Runtime::new("/test").with_database_host(Reader);
            let source = "var d=new Document();d.Area=7341;d.NewField(3,null,4).InsertText().Text.PrintS(\"var local=11;this.mark=17;function detachedFn(){return typeof local;}\");d.Compile(3);d.Execute(3);Output().PrintS(d.NumDoc,'|',d.mark,'|',typeof local,'|',detachedFn());d.Write();";
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
            } else { crate::ks::parser::parse(source).unwrap() };
            let error = runtime.list(&ast).err().expect("detached Write must fail").to_string();
            assert!(error.contains("cannot be saved"), "{error}");
            assert_eq!(runtime.output, "0|17|undefined|undefined");
            assert!(!runtime.document_write_allowed);
        }
    }
    #[test]
    fn detached_document_fields_match_editable_fields_without_write_permission() {
        for compiled in [false, true] {
            let mut runtime = Runtime::new("/test").with_database_host(Reader);
            let source = "var d=new Document();d.Area=7341;var f=d.NewField(4,'2');var g=d.Attr(4);Output().PrintS(f,'|',f===f,'|',f===g,'|',f==g,'|',f<10,'|',f==2);f.Value='02';Output().PrintS('|',g,'|',g<2,'|',g==2);var link=d.NewField(23,1);Output().PrintS('|',link,'|',link.Value,'|',link==1);d.Lock();d.Write();";
            let ast = if compiled {
                crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()
            } else { crate::ks::parser::parse(source).unwrap() };
            let error = runtime.list(&ast).err().expect("detached Write must fail").to_string();
            assert!(error.contains("cannot be saved"), "{error}");
            assert_eq!(runtime.output, "2|True|False|True|False|True|02|True|False|readable|1|False");
        }
    }
    #[test]
    fn test_read_resets_previous_document_and_never_writes_bad_records() {
        let mut runtime=Runtime::new("/test").with_database_host(Reader);
        runtime.document_write_allowed=true;
        let Value::EditDocument(doc)=runtime.new_edit_document_in(7).unwrap() else {panic!()};
        assert_eq!(runtime.edit_call(doc.clone(),"TestRead",&[Value::numeric(1.0)]).unwrap().number().unwrap(),0.0);
        assert_eq!(runtime.edit_property(doc.clone(),"Name".into()).unwrap().text(),"readable");
        for id in [2.0,3.0] {
            assert_eq!(runtime.edit_call(doc.clone(),"TestRead",&[Value::numeric(id)]).unwrap().number().unwrap(),-1.0);
            assert!(matches!(runtime.edit_property(doc.clone(),"Name".into()).unwrap(),Value::Null));
            assert!(runtime.edit_call(doc.clone(),"Lock",&[]).is_err());
            assert!(runtime.edit_call(doc.clone(),"Write",&[]).is_err());
        }
        assert_eq!(runtime.edit_call(doc.clone(),"TestRead",&[Value::numeric(3.0),Value::Bool(true)]).unwrap().number().unwrap(), -1.0);
        assert_eq!(runtime.edit_call(doc,"TestRead",&[Value::numeric(1.0)]).unwrap().number().unwrap(),0.0);
    }
}

pub(super) type Edit = Rc<DraftCell>;
type Streams = HashMap<usize, std::sync::Arc<crate::ks::shared_cell::Cell<super::StreamData>>>;
#[derive(Debug)]
pub(super) struct DraftState {
    pub epoch: std::sync::Arc<()>,
    streams: Streams,
    retired: HashMap<usize,(std::sync::Weak<()>,Box<DraftState>)>,
    pub imported: bool,
    test_read_failed: bool,
    pub scope: u32,
    pub oid: u32,
    pub area: u16,
    pub locked: bool,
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
    pub(super) fn new(scope: u32, record: Option<Record>) -> Self {
        Self {
            properties: Rc::new(RefCell::new(HashMap::new())),
            state: DraftState {
            epoch: std::sync::Arc::new(()),
            streams: HashMap::new(),
            retired: HashMap::new(),
            imported: false,
            test_read_failed: false,
            scope,
            oid: record.as_ref().and_then(|r| r.integer(1024)).unwrap_or(0),
            area: record.as_ref().map_or(u16::MAX, |r| r.area),
            locked: false,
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
            Data::Decimal(d) => super::decimal::Decimal::from_native(d)?.text(),
            Data::Integer(n) => d.link_annotations.get(&self.index)
                .filter(|(oid, _)| oid == n).map(|(_, text)| text.clone())
                .unwrap_or_else(|| n.to_string()),
            Data::Date(d) => format!(
                "{:02}.{:02}.{}",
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
fn scalar(kind: u16, value: &Value) -> Result<Data, Fault> {
    Ok(match kind {
        2 | 3 => Data::String(
            encoding_rs::WINDOWS_1251
                .encode(&value.text())
                .0
                .into_owned(),
        ),
        5 => {
            // KS uses signed sentinels such as -1 for an unset specialization.
            // DB4 stores their two's-complement representation in a DWORD.
            let n = value.number()?;
            if !n.is_finite() || n.fract() != 0.0 || n < i32::MIN as f64 || n > u32::MAX as f64 {
                return Err("invalid document integer".into());
            }
            Data::Integer(n as i64 as u32)
        }
        13 => Data::Decimal(super::decimal::Decimal::parse(&value.text())?.to_native()),
        1 | 12 => {
            let date = match value {
                Value::Date(d) => d.borrow().clone(),
                Value::Number(n) => crate::ks::date::Date::from_number(n.as_f64())?,
                v => crate::ks::date::Date::from_text(&v.text())?,
            };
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
        let draft = Draft::new(scope, None);
        self.track_document_properties(&draft.properties);
        Ok(Value::EditDocument(draft.handle()))
    }
    pub(super) fn assign_stored_area(
        &self,
        oid: u32,
        scope: u32,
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
        if self.document_edits.borrow().contains_key(&(scope, oid)) {
            return Err("Document already has an active edit handle".into());
        }
        let mut draft = Draft::new(scope, Some(self.read_document(oid, scope)?));
        draft.area = 0;
        self.document_edits
            .borrow_mut()
            .insert((scope, oid), draft.handle());
        Ok(())
    }
    pub(super) fn edit_property(&self, doc: Edit, key: String) -> Result<Value, Fault> {
        let d = doc.borrow();
        if !super::document_instance::builtin(&key) { return Ok(d.properties.borrow().get(&key).cloned().unwrap_or(Value::Null)); }
        Ok(match key.as_str() {
            "NumDoc" => Value::numeric(d.oid as f64),
            "Area" => Value::numeric(d.area as f64),
            "Locked" => Value::Bool(d.locked),
            "Ver" if d.oid == 0 => Value::integer(0),
            "Volume" if d.oid == 0 && !d.test_read_failed => Value::Null,
            "Name" => d
                .record()
                .string(1)
                .map(|b| Value::String(crate::db::decode(b).into()))
                .unwrap_or(Value::Null),
            "Base" => return self.database_for(d.scope),
            "Volume" if d.test_read_failed => {
                self.dbhost.as_ref().ok_or("Document reader missing")?.borrow().volumes(d.scope)?
                    .into_iter().next().map(|v|Value::Volume(d.scope,v)).unwrap_or(Value::Null)
            }
            "AreaName" => {
                let s = self.member(self.database_for(d.scope)?, "Struct".into())?;
                let a = self.member(s, d.area.to_string())?;
                return self.member(a, "Name".into());
            }
            "Lock" | "Unlock" | "Write" | "NewField" | "DeleteField" | "Attr" | "Next"
            | "Compile" | "Execute" | "TestRead" => Value::EditMethod(doc.clone(), key),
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
            let oid = d.oid;
            for field in &mut d.fields { if field.as_ref().is_some_and(|f| f.id == 1024) { *field = None; } }
            d.fields.push(Some(Field { id: 1024, wire_type: 5, value: Data::Integer(oid) }));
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
                metadata.timestamp=((p[0]-1980) as u32)<<25 | ((p[1]+1) as u32)<<21 | (p[2] as u32)<<16 | (p[3] as u32)<<11 | (p[4] as u32)<<5 | p[5] as u32/2;
            }
            *kind=Some(0);*file=Some(metadata);return Ok(());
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
        let scope = d.scope;
        drop(held);
        let data = scalar(kind, &value)?;
        let annotation = self.writable_annotation(&data, scope)?;
        let mut held = field.doc.borrow_mut();
        let d = field.state_mut(&mut held)?;
        d.fields[field.index].as_mut().unwrap().value = data;
        d.link_annotations.remove(&field.index);
        if let Some(annotation) = annotation { d.link_annotations.insert(field.index, annotation); }
        Ok(())
    }
    fn writable_annotation(&self, data: &Data, scope: u32) -> Result<Option<(u32, String)>, Fault> {
        let Data::Integer(oid) = data else { return Ok(None); };
        let text = match self.read_document(*oid, scope) {
            Ok(record) => record.string(1).map(crate::db::decode).unwrap_or_else(|| oid.to_string()),
            Err(Fault::Script(_)) => oid.to_string(),
            Err(error) => return Err(error),
        };
        Ok(Some((*oid, text)))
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
        if key == "InsertText" {
            return Ok(Value::Native("field.InsertText".into()));
        }
        if key == "FromStream" {
            return Ok(Value::Native("field.FromStream".into()));
        }
        if key == "Stream" {
            let mut held = field.doc.borrow_mut();
            let d=field.state_mut(&mut held)?;
            if d.imported {
                // Preview is detached from the database and needs no write lock.
                return match &d.field(field.index)?.value {
                    Data::Binary { data, .. } => Ok(InputStream::value(data)),
                    _ => Ok(Value::Null),
                };
            }
            d.check_lock()?;
            let data = match &d.field(field.index)?.value {
                Data::Binary { data, .. } => data.clone(),
                _ => return Ok(Value::Null),
            };
            let stream = d
                .streams
                .entry(field.index)
                .or_insert_with(|| match InputStream::value(&data) {
                    Value::ReadStream(s) => s.core.clone(),
                    _ => unreachable!(),
                })
                .clone();
            drop(held);
            return self.writable_stream_handle(&field,stream);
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
        if doc.imported || doc.field(field.index)?.wire_type != 4 {
            return Err("FromStream requires an editable text field".into());
        }
        let mut source = source.borrow_mut();
        if source.closed { return Err("stream closed".into()); }
        let bytes = source.data.get(source.position..).ok_or("invalid stream position")?;
        if bytes.len() > 16 * 1024 * 1024 { return Err("text stream size limit".into()); }
        let text = if rtf { crate::db::writer::rtf_import::parse(bytes)? }
            else { crate::db::writer::plain_text(bytes.to_vec())? };
        doc.streams.remove(&field.index);
        doc.fields[field.index].as_mut().unwrap().value = text;
        source.position = source.data.len();
        Ok(Value::Null)
    }
    pub(super) fn edit_existing(
        &mut self,
        oid: u32,
        scope: u32,
        method: &str,
        args: &[Value],
    ) -> Result<Value, Fault> {
        self.allow_document_write()?;
        let existing = self.document_edits.borrow().get(&(scope, oid)).cloned();
        let doc = if let Some(d) = existing {
            d
        } else {
            if method != "Lock" {
                return Err("Document must be locked before editing".into());
            }
            let d = Draft::new(scope, Some(self.read_document(oid, scope)?)).handle();
            self.document_edits
                .borrow_mut()
                .insert((scope, oid), d.clone());
            d
        };
        self.edit_call(doc, method, args)
    }
    pub(super) fn edit_call(
        &mut self,
        doc: Edit,
        method: &str,
        args: &[Value],
    ) -> Result<Value, Fault> {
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
            let record = self.dbhost.as_ref().ok_or("Document reader missing")?.borrow().read(scope, oid);
            crate::execution::check()?;
            return match record {
                Ok(Some(record)) => {
                    let properties = doc.borrow().properties.clone();
                    doc.replace(Draft { properties, ..Draft::new(scope, Some(record)) });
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
        if method == "Write" || method == "Lock" && doc.borrow().oid == 0 { self.allow_document_write()?; }
        if doc.borrow().test_read_failed {
            return Err("Cannot edit an unreadable document; partial-record recovery is not supported".into());
        }
        if doc.borrow().imported {
            return Err("Imported snapshots must be saved through the KOD import form".into());
        }
        if matches!(method, "Lock" | "Unlock" | "Write") && !args.is_empty() {
            return Err("Document lock/write expects no arguments".into());
        }
        if method == "Lock" {
            let mut d = doc.borrow_mut();
            if d.locked {
                return Ok(Value::Bool(true));
            }
            if d.oid == 0 {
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
            } else if let Some(expected) = &d.expected {
                if self
                    .dbhost
                    .as_ref()
                    .ok_or("Document reader missing")?
                    .borrow()
                    .read(d.scope, d.oid)?
                    .as_ref()
                    != Some(expected)
                {
                    return Err("Документ изменён. Откройте актуальную редакцию.".into());
                }
            }
            if self
                .document_edits
                .borrow()
                .get(&(d.scope, d.oid))
                .is_some_and(|other| !same(other, &doc))
            {
                return Err("Document already has an active edit handle".into());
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
                return Err("Document must be locked before writing".into());
            }
            d.check_lock()?;
            let record = d.record();
            self.dbhost
                .as_ref()
                .ok_or("Document writer missing")?
                .borrow_mut()
                .write_document(d.scope, &record, d.expected.as_ref())?;
            d.expected = Some(record);
            return Ok(Value::Bool(true));
        }
        if method == "Compile" || method == "Execute" {
            if args.is_empty() || args.len() > 2 {
                return Err("temporary document method arguments".into());
            }
            let id = {
                let d = doc.borrow();
                self.field_definition(d.scope, d.area, &args[0])?.ok_or("temporary script field missing")?.0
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
            doc.borrow().check_lock()?;
            // A failed Compile invalidates the previous executable revision.
            {
                let mut d = doc.borrow_mut();
                d.compiled_attrs.insert(id);
                let indices = d.fields.iter().enumerate().filter_map(|(i, f)|
                    f.as_ref().and_then(|f| f.compiled_code(id)).map(|_| i)).collect::<Vec<_>>();
                for i in indices { d.fields[i] = None; d.streams.remove(&i); }
            }
            let source = {
                let d = doc.borrow();
                let (id, kind) = self
                    .field_definition(d.scope, d.area, &args[0])?
                    .ok_or("temporary script field missing")?;
                if kind != 4 {
                    return Err("temporary script requires a text field".into());
                }
                let index = d
                    .fields
                    .iter()
                    .position(|f| {
                        f.as_ref()
                            .is_some_and(|f| f.id == id && f.wire_type == kind)
                    })
                    .ok_or("temporary script field missing")?;
                if let Some(stream) = d.streams.get(&index) {
                    let stream = stream.borrow();
                    if stream.charset == "utf-8" { std::str::from_utf8(&stream.data).map_err(|_| "invalid UTF-8 script")?.to_owned() }
                    else { crate::db::decode(&stream.data) }
                } else { crate::db::decode(crate::document::bytes(d.field(index)?)?) }
            };
            let code = crate::ks::compiler::compile(&source).map_err(|e| Fault::api(7005, e))?;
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
            let (id, mut kind) = self
                .field_definition(d.scope, d.area, &args[0])?
                .ok_or_else(|| {
                    Fault::Script(Value::ScriptException(format!(
                        "Unknown field '{}' in area {}",
                        args[0].text(),
                        d.area
                    )))
                })?;
            if id == 1024 {
                return Err("Document identity is immutable".into());
            }
            if let Some(explicit)=args.get(2).filter(|v|!matches!(v,Value::Null)) {
                kind=integer(explicit,u16::MAX as u32)? as u16;
                if !matches!(kind,1|2|3|4|5|8|12|13|14) {return Err("Unsupported explicit NewField type".into());}
            }
            let scope = d.scope;
            drop(d);
            let value = if let Some(v) = args.get(1).filter(|v| !matches!(v,Value::Null)) {
                scalar(kind, v)?
            } else {
                match kind {
                    2 | 3 => Data::String(vec![]),
                    5 => Data::Integer(0),
                    4 => Data::Text(vec![]),
                    1 => Data::Date([0; 4]),
                    12 => Data::Timestamp([0; 8]),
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
                }
            };
            let annotation = self.writable_annotation(&value, scope)?;
            let mut d = doc.borrow_mut();
            let index = d.fields.len();
            d.fields.push(Some(Field {
                id,
                wire_type: kind,
                value,
            }));
            if let Some(annotation) = annotation { d.link_annotations.insert(index, annotation); }
            return Ok(Value::WritableField(Rc::new(WritableField { identity:std::sync::Arc::new(()),
                epoch: d.epoch.clone(),
                doc: doc.clone(),
                index,
            })));
        }
        if method == "DeleteField" {
            let [Value::WritableField(field)] = args else {
                return Err("DeleteField expects a writable field".into());
            };
            if !same(&doc, &field.doc) {
                return Err("Field belongs to another document".into());
            }
            let mut d = doc.borrow_mut();
            d.check_lock()?;
            if d.field(field.index)?.id == 1024 {
                return Err("Document identity is immutable".into());
            }
            let old = d.field(field.index)?;
            let identity = (old.id, old.wire_type);
            d.deleted_fields.insert(field.index, identity);
            d.fields[field.index] = None;
            d.streams.remove(&field.index);
            return Ok(Value::Bool(true));
        }
        Err(format!("Unsupported persistent document method {method}").into())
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
            if args.len() > 2 {
                return Err("Document.Next expects field[, checkLinks]".into());
            }
            let Some(Value::WritableField(f)) = args.first() else {
                return Ok(Value::Null);
            };
            if !same(&doc, &f.doc) {
                return Err("Field belongs to another document".into());
            }
            let (id, kind) = match d.field(f.index) {
                Ok(field) => (field.id, field.wire_type),
                Err(_) => return Ok(Value::Null),
            };
            (
                id,
                kind,
                f.index + 1,
                !matches!(args.get(1), Some(Value::Bool(false))),
            )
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
        // Do not hold a draft borrow while resolving a link to itself.
        let candidates = d
            .fields
            .iter()
            .enumerate()
            .skip(start)
            .filter_map(|(i, f)| {
                f.as_ref()
                    .filter(|f| f.id == attr && f.wire_type == kind)
                    .map(|f| (i, f.clone()))
            })
            .collect::<Vec<_>>();
        let scope = d.scope;
        drop(d);
        for (index, field) in candidates {
            if check {
                if let Data::Integer(oid) = field.value {
                    match self.read_document(oid, scope) {
                        Ok(_) => {}
                        Err(Fault::Script(_)) => continue,
                        Err(e) => return Err(e),
                    }
                }
            }
            let annotation = self.writable_annotation(&field.value, scope)?;
            if let Some(annotation) = annotation { doc.borrow_mut().link_annotations.insert(index, annotation); }
            return Ok(Value::WritableField(Rc::new(WritableField { identity:std::sync::Arc::new(()),
                epoch: doc.borrow().epoch.clone(),
                doc: doc.clone(),
                index,
            })));
        }
        Ok(Value::Null)
    }
}
