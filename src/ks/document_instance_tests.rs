use super::*;
use crate::db::{fields::{Field, Record, Value as Data}, schema::{Area, Schema}};
use crate::ks::database::{DatabaseHost, Volume};

include!("document_instance_cases.rs");

struct Reader { code_only: bool }
impl DatabaseHost for Reader {
    fn create(&mut self) -> Result<u32, String> { unreachable!() }
    fn open(&mut self, _: u32, _: &str, _: &[bool]) -> Result<Volume, OpenError> { unreachable!() }
    fn remove(&mut self, _: u32, _: u32) -> Result<(), String> { unreachable!() }
    fn volumes(&self, _: u32) -> Result<Vec<Volume>, String> { Ok(vec![]) }
    fn schema(&self, _: u32) -> Result<Schema, String> {
        Ok(Schema { areas: [(1010, Area { id: 1010, flags: 0, name: "Library".into(), fields:
            [(1, 2, "Name"), (3, 4, "Text")].into_iter().map(|(id, kind, name)| (id,
                crate::db::schema::Field { id, kind, flags: 0, reference: 0, name: name.into() })).collect()
        })].into() })
    }
    fn attribute(&self, _: u32, _: u32, name: &str) -> Result<u16, String> {
        match name { "Text" => Ok(3), _ => Err("Unknown attribute".into()) }
    }
    fn query(&self, _: u32, _: &str) -> Result<Vec<u32>, String> { unreachable!() }
    fn read(&self, _: u32, oid: u32) -> Result<Option<Record>, String> {
        if oid != 1900036900 { return Ok(None); }
        let program =
            Field { id: 3, wire_type: 8, value: Data::Binary {
                data: crate::ks::compiler::compile(LIB_SOURCE)?, kind: Some(3), file: None } };
        let mut fields = vec![
            Field { id: 1024, wire_type: 5, value: Data::Integer(oid) },
            Field { id: 1, wire_type: 2, value: Data::String(b"docprops036_lib".to_vec()) }, program,
        ];
        if !self.code_only { fields.push(Field { id: 3, wire_type: 4, value: crate::db::writer::plain_text(LIB_SOURCE.as_bytes().to_vec())? }); }
        Ok(Some(Record { area: 1010, flags: 0, fields: fields.into() }))
    }
}

#[test]
fn document_handles_and_compilation_match_native_in_both_execution_paths() {
    for write in [false, true] { for code_only in [false, true] { for compiled in [false, true] {
        for &(name, source, expected) in DOCUMENT_CASES {
            let mut runtime = Runtime::new("/test").with_database_host(Reader { code_only });
            runtime.document_write_allowed = write;
            let ast = if compiled { crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap() }
                else { parser::parse(source).unwrap() };
            let actual = runtime.render(&ast);
            assert_eq!(actual.as_deref(), Ok(expected), "{name}: write={write}, compiled={compiled}, code_only={code_only}");
        }
    } } }
}

#[test]
fn document_host_contracts_match_native_with_source_and_bytecode_callers() {
    let cases = [
        ("var a=new Document(1900036900);var b=a;a.x=17;Output().PrintS(a.TestRead(1900036999),'/',a.NumDoc,'/',b.NumDoc,'/',a.x);", "-1/0/0/17"),
        ("var a=new Document(1900036900);a.NumDoc=0;Output().PrintS(a.NumDoc,'/',a.Name,';');try{a.Execute(3);}catch(e){Output().PrintS(e.Code);}", "0/docprops036_lib;603"),
        ("var a=new Document();Output().PrintS(a,'/',a.Area,'/',a==0,'/',a=='0','/',a+1,';');try{a.NumDoc='1';}catch(e){Output().PrintS(e.Code,';');}a.NumDoc=-1;Output().PrintS(a.NumDoc);", "0/65535/True/True/1;7002;4294967295"),
        ("var a=new Document(1900036900);var f=a.Execute;Output().PrintS(typeof f,'/',f==null,'/');try{f(3);}catch(e){Output().PrintS(e.Code);}", "undefined/True/7010"),
        ("var a=new Document(1900036900);try{a.Compile(3);}catch(e){Output().PrintS(e.Code,';');}Output().PrintS(a.Lock(),'/');try{a.TestRead(1900036900);}catch(e){Output().PrintS(e.Code,'/');}Output().PrintS(a.Compile(3,true),'/',a.Unlock());", "658;True/610/True/True"),
    ];
    for compiled in [false,true] { for &(source, expected) in &cases {
        let mut runtime = Runtime::new("/test").with_database_host(Reader { code_only:false });
        let ast = if compiled { crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap() }
            else { parser::parse(source).unwrap() };
        assert_eq!(runtime.render(&ast).as_deref(), Ok(expected), "compiled={compiled}: {source}");
    }}
}

#[test]
fn compiled_document_is_published_only_by_authorized_write() {
    struct Store { record: Rc<RefCell<Record>>, writes: Rc<std::cell::Cell<usize>> }
    impl DatabaseHost for Store {
        fn create(&mut self)->Result<u32,String>{unreachable!()}
        fn open(&mut self,_:u32,_:&str,_:&[bool])->Result<Volume,OpenError>{unreachable!()}
        fn remove(&mut self,_:u32,_:u32)->Result<(),String>{unreachable!()}
        fn volumes(&self,_:u32)->Result<Vec<Volume>,String>{Ok(vec![])}
        fn schema(&self,s:u32)->Result<Schema,String>{Reader{code_only:false}.schema(s)}
        fn attribute(&self,s:u32,o:u32,n:&str)->Result<u16,String>{Reader{code_only:false}.attribute(s,o,n)}
        fn query(&self,_:u32,_:&str)->Result<Vec<u32>,String>{unreachable!()}
        fn read(&self,_:u32,oid:u32)->Result<Option<Record>,String>{Ok((oid==1900036900).then(||self.record.borrow().clone()))}
        fn write_document(&mut self,_:u32,r:&Record,expected:Option<&Record>)->Result<(),String>{
            assert_eq!(expected,Some(&*self.record.borrow()));
            *self.record.borrow_mut()=r.clone();self.writes.set(self.writes.get()+1);Ok(())
        }
    }
    for compiled in [false,true] { for allowed in [false,true] {
        let mut original=Reader{code_only:false}.read(0,1900036900).unwrap().unwrap();
        let mut fields=original.fields.to_vec();
        for f in &mut fields {
            if f.wire_type==4 { f.value=crate::db::writer::plain_text(b"Output().PrintS('text;');".to_vec()).unwrap(); }
            if f.wire_type==8 { f.value=Data::Binary{data:crate::ks::compiler::compile("Output().PrintS('code;');").unwrap(),kind:Some(3),file:None}; }
        }
        original.fields=fields.into();
        let record=Rc::new(RefCell::new(original.clone()));let writes=Rc::new(std::cell::Cell::new(0));
        let mut runtime=Runtime::new("/test").with_database_host(Store{record:record.clone(),writes:writes.clone()});
        runtime.document_write_allowed=allowed;
        let source="var a=new Document(1900036900);a.Lock();a.Compile(3);a.Execute(3);a.Unlock();new Document(1900036900).Execute(3);a.Lock();Output().PrintS(a.Write(),'/');a.Unlock();new Document(1900036900).Execute(3);";
        let ast=if compiled {crate::ks::compiled::parse(&crate::ks::compiler::compile(source).unwrap()).unwrap()}else{parser::parse(source).unwrap()};
        let result=runtime.render(&ast);
        if allowed {assert_eq!(result.as_deref(),Ok("text;code;True/text;"));assert_eq!(writes.get(),1);}
        else {assert!(result.unwrap_err().contains("authenticated"));assert_eq!(writes.get(),0);assert_eq!(*record.borrow(),original);}
    }}
}

#[test]
fn document_self_reference_is_released_with_runtime() {
    let weak;
    {
        let mut runtime = Runtime::new("/test");
        let value = runtime.document(11, 0);
        weak = Rc::downgrade(&value.document_properties().unwrap());
        runtime.assign_member(value.clone(), "self".into(), value).unwrap();
        assert!(weak.upgrade().is_some());
    }
    assert!(weak.upgrade().is_none());
}

#[test]
fn request_cleanup_releases_document_cycles_and_keeps_directory_handles() {
    let mut runtime = Runtime::new("/test");
    let retained = runtime.document(11, 0);
    runtime.assign_member(retained.clone(), "self".into(), retained.clone()).unwrap();
    runtime.scopes[0].borrow_mut().insert("library".into(), retained.clone());
    let weak = {
        let transient = runtime.document(12, 0);
        let weak = Rc::downgrade(&transient.document_properties().unwrap());
        runtime.assign_member(transient.clone(), "self".into(), transient).unwrap();
        weak
    };
    runtime.release_unused_databases();
    assert!(weak.upgrade().is_none());
    assert!(equal(&runtime.member(retained.clone(), "self".into()).unwrap(), &retained));
}
