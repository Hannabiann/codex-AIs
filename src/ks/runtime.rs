//! Bounded source interpreter. Host/database APIs are explicit missing dependencies.

use super::parser::{self, Expr, Part, Stmt};
use super::number::Number;
#[path = "call_arguments.rs"]
mod call_arguments;
use call_arguments::CallArguments;
#[path = "array_search.rs"]
mod array_search;
#[path = "array_mutation.rs"]
mod array_mutation;
#[path = "array_sort.rs"]
mod array_sort;
#[path = "math.rs"]
mod math;
#[path = "boxed_scalar.rs"]
mod boxed_scalar;
#[path = "string_methods.rs"]
mod string_methods;
#[path = "string_pattern.rs"]
mod string_pattern;
#[path = "ole_array.rs"]
mod ole_array;
#[path = "class.rs"]
mod class;
#[path = "base64.rs"]
mod base64;
#[path = "compiled_runtime.rs"]
mod compiled_runtime;
#[path = "cursor_fold.rs"]
mod cursor_fold;
#[path = "reference_plan.rs"]
mod reference_plan;
#[cfg(ks_jit)]
#[path = "jit.rs"]
mod jit;
#[path = "with_context.rs"]
mod with_context;
#[path = "program.rs"]
mod program;
#[path = "shared_state.rs"]
pub(crate) mod shared_state;
#[path = "shared_graph.rs"]
pub(crate) mod shared_graph;
#[path = "comparison.rs"]
mod comparison;
#[path = "schema_view.rs"]
mod schema_view;
#[path = "schema_iteration.rs"]
mod schema_iteration;

#[path = "path_settings.rs"]
mod path_settings;
#[path = "url_codec.rs"]
mod url_codec;
#[path = "registry_host.rs"]
mod registry_host;
#[path = "system_settings.rs"]
mod system_settings;
#[path = "registry_write.rs"]
mod registry_write;
#[path = "error_diagnostics.rs"]
mod error_diagnostics;

#[path = "attachment_files.rs"]
mod attachment_files;
#[path = "letter_receipt.rs"]
mod letter_receipt;
#[path = "context_mark.rs"]
mod context_mark;
#[path = "database_lifetime.rs"]
mod database_lifetime;
#[path = "decimal.rs"]
pub(crate) mod decimal;
#[path = "document_fields.rs"]
mod document_fields;
#[path = "document_kod.rs"]
mod document_kod;
#[path = "maintenance.rs"]
mod maintenance;
#[path = "archive.rs"]
mod archive;
#[path = "inet_addr.rs"]
mod inet_addr;
#[path = "shell_host.rs"]
mod shell_host;
#[path = "exchange.rs"]
mod exchange;
use exchange::mail_object;
#[path = "rtf_bookmarks.rs"]
mod rtf_bookmarks;
#[path = "document_write.rs"]
mod document_write;
#[path = "document_instance.rs"]
mod document_instance;
#[path = "document_view.rs"]
mod document_view;

#[path = "file_access.rs"]
mod file_access;
#[path = "sql_properties.rs"]
mod sql_properties;
#[path = "sql_stream.rs"]
mod sql_stream;
#[path = "stream_read.rs"]
mod stream_read;
#[path = "stream_codec.rs"]
mod stream_codec;
#[path = "stream_transfer.rs"]
mod stream_transfer;
#[path = "request_file.rs"]
pub(crate) mod request_file;
#[path = "kjson.rs"]
mod kjson;
#[path = "object_slots.rs"]
mod object_slots;

#[path = "form_doc.rs"]
mod form_doc;
#[path = "format_dom.rs"]
mod format_dom;
#[path = "form_list.rs"]
mod form_list;
#[path = "picture.rs"]
mod picture;
#[path = "packing_vars.rs"]
mod packing_vars;
#[path = "record_list.rs"]
mod record_list;

/// prepareStatement binds a live List, while an existing result cursor owns
/// its rows. Share the list cell, never the interpreter or a borrowed view.
#[derive(Clone, Debug)]
pub struct StatementList {
    pub(super) scope: u32,
    pub(super) area: u16,
    handle: Arc<super::shared_cell::Cell<record_list::RecordList>>,
}

#[path = "report_cells.rs"]
mod report_cells;
#[path = "report_document.rs"]
mod report_document;
#[path = "report_rtf.rs"]
mod report_rtf;
#[path = "report_text.rs"]
mod report_text;

#[path = "web_request.rs"]
mod web_request;
#[path = "request_identity.rs"]
mod request_identity;
pub(crate) use request_identity::RequestIdentity;
#[path = "xls_report.rs"]
mod xls_report;
#[path = "workbook_host.rs"]
mod workbook_host;
#[path = "xml_report.rs"]
mod xml_report;
#[path = "xml_ole.rs"]
mod xml_ole;
#[path = "hashed_data.rs"]
mod hashed_data;
#[path = "bras_export.rs"]
mod bras_export;
#[path = "shell_stream.rs"]
mod shell_stream;
#[path = "xml_sax.rs"]
pub(crate) mod xml_sax;
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

// Native KS treats '[' inside a character class as a literal. Rust regex
// accepts nested classes, which silently changes the native JSON tokenizer.
// POSIX classes such as [[:digit:]] retain their existing meaning.
fn legacy_regex_pattern(pattern: &str) -> String {
    let mut out=String::with_capacity(pattern.len());
    let mut chars=pattern.chars().peekable();
    let mut in_class=false;
    let mut posix=false;
    while let Some(ch)=chars.next() {
        if ch=='\\' {
            out.push(ch);
            if let Some(next)=chars.next() {out.push(next);}
            continue;
        }
        if ch=='[' {
            if in_class {
                if chars.peek()==Some(&':') {posix=true;} else {out.push('\\');}
            } else {in_class=true;}
        } else if ch==']' {
            if posix {posix=false;} else {in_class=false;}
        }
        out.push(ch);
    }
    out
}
type Object = Rc<RefCell<HashMap<String, Value>>>;

struct CallFrame {
    label: String,
    function: Rc<Function>,
    arguments: Rc<CallArguments>,
    receiver: Option<std::rc::Weak<RefCell<HashMap<String, Value>>>>,
    locals: Object,
    callsite: Option<parser::SourceSpan>,
}

type Loader<'a> = Box<dyn Fn(u32, u16) -> Result<String, String> + 'a>;
type Documents<'a> = Box<dyn Fn(u32) -> Result<Option<crate::db::fields::Record>, String> + 'a>;
type Query<'a> = Box<dyn Fn(&str) -> Result<Vec<u32>, String> + 'a>;
#[derive(Debug, Clone)]
struct Function {
    params: Rc<Vec<String>>,
    body: Arc<Vec<Stmt>>,
    env: Rc<Vec<Object>>,
    name: Option<String>,
    properties: Object,
    local_assignments: bool,
    // A native function's own name refers to this invocation, not to the
    // mutable global declaration. Returned invocation handles retain arguments.
    activation_args: Option<Rc<CallArguments>>,
}
#[derive(Clone)]
enum Enumeration {
    Unkeyed { steps: u32 },
    Fields(schema_iteration::Cursor),
    DocumentFields { owner: Value, next: usize },
    Keys(std::vec::IntoIter<Value>),
    Array { object: Object, next: usize },
    List { list: Rc<super::shared_cell::LocalCell<record_list::RecordList>>, next: usize },
}
impl Enumeration {
    fn next(&mut self, runtime: &mut Runtime<'_>, source: Option<&Value>) -> Result<Option<Value>, Fault> {
        Ok(match self {
            Self::Unkeyed { steps } => {
                // K5 never advances Condition, DefField or scalar field cursors. Bounded legacy
                // loops can exit with break. Fail closed on a runaway loop
                // without imposing a limit on real List or schema cursors.
                const MAX_UNKEYED_STEPS: u32 = 100_000;
                if *steps >= MAX_UNKEYED_STEPS {
                    return Err(Fault::api(7010, "No iterable keys on this object"));
                }
                *steps += 1;
                Some(Value::Null)
            }
            Self::Fields(cursor) => cursor.next(runtime, source),
            Self::DocumentFields { owner, next } => {
                if *next >= runtime.fields_len(owner)? { return Ok(None); }
                let index = Value::integer(*next as i64);
                *next += 1;
                Some(index)
            }
            Self::Keys(keys) => keys.next(),
            Self::List { list, next } => {
                // K5 tests the current ordered position on every step. A
                // multi-valued sort can have more positions than List.Size,
                // and Add/Delete in the loop can change the next position.
                if runtime.list_item(&list.borrow(), *next)?.is_none() {
                    return Ok(None);
                }
                let key = Value::integer(*next as i64);
                *next += 1;
                Some(key)
            }
            Self::Array { object, next } => {
                let length = object.borrow().get("length").and_then(|v| v.number().ok()).unwrap_or(0.0) as usize;
                if *next >= length { return Ok(None); }
                let key = Value::integer(*next as i64);
                *next += 1;
                Some(key)
            }
        })
    }
}
#[derive(Debug, Default)]
struct TempState {
    fields: HashMap<String, Arc<super::shared_cell::Cell<String>>>,
    compiled: HashMap<String, Vec<u8>>,
}
#[derive(Debug)]
struct TempDocument {
    properties: Object,
    state: Arc<super::shared_cell::Cell<TempState>>,
}
struct TempGuard<'a> {
    properties:Object,
    state:std::sync::MutexGuard<'a,TempState>,
}
impl std::ops::Deref for TempGuard<'_> { type Target=TempState; fn deref(&self)->&TempState { &self.state } }
impl std::ops::DerefMut for TempGuard<'_> { fn deref_mut(&mut self)->&mut TempState { &mut self.state } }
impl TempDocument {
    fn new(properties:Object)->Rc<Self> { Rc::new(Self {properties,state:Arc::new(super::shared_cell::Cell::new(TempState::default()))}) }
    fn borrow(&self)->TempGuard<'_> { TempGuard {properties:self.properties.clone(),state:self.state.borrow()} }
    fn borrow_mut(&self)->TempGuard<'_> { self.borrow() }
}
#[derive(Debug)]
struct StreamData {
    sql: Option<sql_stream::Source>,
    changed: bool,
    native_memory: bool,
    virtual_text: bool,
    data: Vec<u8>,
    // Stored rich text reports its encoded byte length, including font markers.
    encoded_extra: usize,
    position: usize,
    // A copy into a backing field can have a separate read and append position.
    // A VirtualText pair instead uses a single insertion cursor.
    copied_write_end: Option<usize>,
    charset: String,
    closed: bool,
}
impl StreamData {
    fn set_property(&mut self, key: &str, value: Value) -> Result<(), Fault> {
        if self.closed {
            return Err("stream closed".into());
        }
        match key {
            "CharSet" => {
                let charset = value.text().to_lowercase();
                if !matches!(charset.as_str(), "windows-1251" | "utf-8") {
                    return Err("unsupported input stream charset".into());
                }
                self.charset = charset;
            }
            _ => return Err("input stream property is read-only".into()),
        }
        Ok(())
    }

    fn insert_text(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        // SQLStream accepts the Stream write API but has no writable sink.
        // It must keep both the original bytes and its current read offset.
        if self.sql.is_some() { return Ok(()); }
        if self.data.len().saturating_add(bytes.len()) > 16 * 1024 * 1024 {
            return Err("stream size limit".into());
        }
        self.changed |= !bytes.is_empty();
        if let Some(end) = self.copied_write_end.take() {
            self.position = end;
        }
        if self.position == self.data.len() {
            self.data.extend_from_slice(bytes);
        } else {
            self.data
                .splice(self.position..self.position, bytes.iter().copied());
        }
        self.position += bytes.len();
        Ok(())
    }

 }
#[derive(Debug)]
struct InputStream {
    identity: Arc<()>,
    core: Arc<super::shared_cell::Cell<StreamData>>,
    properties: Object,
    text_cursor: Option<Arc<super::shared_cell::Cell<TextCursor>>>,
}
#[derive(Debug, Default, Clone, Copy)]
struct TextCursor { position: usize, copied_write_end: Option<usize>, closed: bool }
struct StreamGuard<'a> {
    core: std::sync::MutexGuard<'a, StreamData>,
    cursor: Option<std::sync::MutexGuard<'a, TextCursor>>,
    saved: TextCursor,
}
impl std::ops::Deref for StreamGuard<'_> { type Target=StreamData; fn deref(&self)->&StreamData { &self.core } }
impl std::ops::DerefMut for StreamGuard<'_> { fn deref_mut(&mut self)->&mut StreamData { &mut self.core } }
impl Drop for StreamGuard<'_> {
    fn drop(&mut self) {
        if let Some(cursor) = &mut self.cursor {
            **cursor = TextCursor { position:self.core.position, copied_write_end:self.core.copied_write_end, closed:self.core.closed };
            self.core.position = self.saved.position.min(self.core.data.len());
            self.core.copied_write_end = self.saved.copied_write_end.map(|end| end.min(self.core.data.len()));
            self.core.closed = self.saved.closed;
        }
    }
}
impl InputStream {
    fn borrow(&self)->StreamGuard<'_> {
        let cursor = self.text_cursor.as_ref().map(|cursor| cursor.borrow());
        let mut core = self.core.borrow();
        let saved = TextCursor { position:core.position, copied_write_end:core.copied_write_end, closed:core.closed };
        if let Some(cursor) = &cursor {
            core.position = cursor.position.min(core.data.len());
            core.copied_write_end = cursor.copied_write_end.map(|end| end.min(core.data.len()));
            core.closed = cursor.closed;
        }
        StreamGuard {core,cursor,saved}
    }
    fn borrow_mut(&self)->StreamGuard<'_> { self.borrow() }
    fn text_view(&self)->Value {
        let Value::ReadStream(mut view) = Self::from_core(self.core.clone()) else {unreachable!()};
        Rc::get_mut(&mut view).unwrap().text_cursor = Some(Arc::new(super::shared_cell::Cell::new(TextCursor::default())));
        Value::ReadStream(view)
    }
    fn value(data:&[u8])->Value {
        Self::from_bytes(data.to_vec(), None)
    }
    fn from_bytes(data: Vec<u8>, sql: Option<sql_stream::Source>) -> Value {
        Self::from_core(Arc::new(super::shared_cell::Cell::new(StreamData {
            changed:false,sql,native_memory:false,virtual_text:false,data,encoded_extra:0,position:0,copied_write_end:None,
            charset:"windows-1251".into(),closed:false,
        })))
    }
    fn from_core(core:Arc<super::shared_cell::Cell<StreamData>>)->Value {
        Value::ReadStream(Rc::new(Self {identity:Arc::new(()),core,text_cursor:None,properties:Rc::new(RefCell::new(HashMap::from([
            ("Escape".into(),Value::Null),
            ("escapeStr".into(),Value::Null),
            ("CharSet".into(),Value::Null),
        ])))}))
    }
    fn set_property(&self,key:&str,value:Value)->Result<(),Fault> {
        let (memory, virtual_text, sql) = {
            let core = self.borrow();
            if core.closed { return Err("stream closed".into()); }
            (core.native_memory, core.virtual_text || core.sql.is_some(), core.sql.is_some())
        };
        match key {
            "Escape"=>{self.properties.borrow_mut().insert(key.into(),value);Ok(())}
            "escapeStr"=>{self.properties.borrow_mut().insert(key.into(),Value::String(value.text().into()));Ok(())}
            "position" if virtual_text || memory => Err(Fault::api(7012, "")),
            "textMode" if virtual_text => {
                if !matches!(value, Value::Bool(_)) { return Err(Fault::api(7002, "")); }
                self.properties.borrow_mut().insert(key.into(), value);
                Ok(())
            }
            "CharSet" if virtual_text=>{
                // The native labels are case sensitive. The encoding affects
                // subsequent text writes only, never existing or copied bytes.
                let charset=value.text();
                self.properties.borrow_mut().insert(key.into(),Value::String(
                    if matches!(charset.as_str(),"windows-1251" | "koi8-r") {charset.into()} else {"".into()}));Ok(())
            }
            "CharSet" if memory=>{
                // Native field-memory interfaces start without a charset label;
                // assigning UTF-8 leaves it empty. Each getter owns its options.
                let charset=value.text().to_lowercase();
                self.properties.borrow_mut().insert(key.into(),if charset=="windows-1251" {Value::String(charset.into())}else{Value::Null});Ok(())
            }
            "FileName" | "ModifyTime" if sql => Ok(()),
            _ if sql && sql_stream::builtin(key) => Err(Fault::api(7012, "")),
            _ if sql => sql_properties::store(&self.properties, key, Some(value)),
            _=>self.borrow_mut().set_property(key,value),
        }
    }
}
#[derive(Clone, Debug)]
enum Value {
    Paths(Object),
    ObjectOrder(Arc<object_slots::Order>),
    NodeParent(std::rc::Weak<RefCell<HashMap<String, Value>>>),
    Mail(mail_object::Handle),
    HashedData(hashed_data::Handle),
    HashedDataMethod(hashed_data::Handle, String),
    Xml(xml_ole::Handle),
    XmlMethod(xml_ole::Handle, String),
    OleArray(Object),
    OleArrayMethod(Object, String),
    EditDocument(document_write::Edit),
    EditMethod(document_write::Edit, String),
    WritableField(Rc<document_write::WritableField>),
    FormTab(Rc<form_doc::Tab>),
    FormTabMethod(Rc<form_doc::Tab>),
    RichField(Rc<RefCell<form_doc::RichText>>),
    RichMethod(Rc<RefCell<form_doc::RichText>>, String),
    List(Rc<super::shared_cell::LocalCell<record_list::RecordList>>),
    ListMethod(Rc<super::shared_cell::LocalCell<record_list::RecordList>>, String),
    Css(Rc<super::shared_cell::LocalCell<Vec<String>>>),
    CssRules(Arc<()>, Rc<super::shared_cell::LocalCell<Vec<String>>>),
    CssMethod(Rc<super::shared_cell::LocalCell<Vec<String>>>, String),
    Signal(std::sync::Arc<super::signal::Signal>),
    SignalMethod(std::sync::Arc<super::signal::Signal>, String),
    HttpOutput,
    LogFile(Arc<file_access::WriteFile>),
    LogMethod(Arc<file_access::WriteFile>, String),
    Regex(Rc<workbook_host::Expression>),
    Mutex(Arc<super::mutex::NamedMutex>),
    MutexMethod(Arc<super::mutex::NamedMutex>, String),
    RegistryKey(Arc<registry_host::Key>),
    RegistryValue(Arc<crate::db::registry::Entry>),
    RegistryMethod(u32, String),
    DirStat(super::file_list::Entry),
    File(Rc<file_access::ReadFile>),
    // KS probes parent paths and configured exchange directories outside the root.
    // This is only a directory probe, never a handle for listing or reading them.
    DirectoryProbe(Rc<file_access::ReadFile>),
    FileMethod(Rc<file_access::ReadFile>, String),
    FilePath(Arc<super::shared_cell::Cell<String>>),
    InetAddr(Arc<inet_addr::Addresses>),
    PathMethod(Arc<super::shared_cell::Cell<String>>, String),
    TempDocument(Rc<TempDocument>),
    TempMethod(Rc<TempDocument>, String),
    TextField(Arc<super::shared_cell::Cell<String>>),
    FieldMethod(Arc<super::shared_cell::Cell<String>>),
    TextStream(Arc<super::shared_cell::Cell<String>>),
    RichStream(Arc<super::shared_cell::Cell<String>>),
    StreamMethod(Arc<super::shared_cell::Cell<String>>, String),
    ReadStream(Rc<InputStream>),
    ReadStreamMethod(Rc<InputStream>, String),
    Date(super::date::Handle),
    DateMethod(super::date::Handle, String),
    Definition(Arc<schema_view::View>),
    Database(Object),
    DatabaseMethod(Object, String),
    Volume(u32, super::database::Volume),
    Application(Object),
    Host(super::host::Handle),
    HostMethod(super::host::Handle, String),
    Null,
    Bool(bool),
    Number(Number),
    Scalar(Arc<boxed_scalar::Scalar>),
    Decimal(decimal::LongDouble),
    DecimalMethod(decimal::LongDouble, String),
    // Native `===` tests string identity; `==` compares its text. Cloning a
    // variable or argument must preserve identity, unlike a new literal.
    String(super::ks_string::Text),
    /// A caught native KS string exception (Code 668), distinct from a string.
    ScriptException(String),
    ApiException(u32, String),
    Function(Rc<Function>),
    Native(String),
    Object(Object),
    Array(Object),
    Arguments(Object),
    ArrayMethod(Object, String),
    ReadOnlyObject(Object),
    Unavailable(String),
    // A retained record of a native Document. Kept out of writable
    // buffers until the handle is actually edited.
    RecordImage(Arc<crate::db::fields::Record>),
    StoredField(std::sync::Arc<document_fields::Field>),
    StoredFieldMethod(std::sync::Arc<document_fields::Field>, String),
    Document(u32, u32, Object),
    DocumentMethod(u32, u32, String, Object),
    StringMethod(super::ks_string::Text, String),
}
// The implementation requests %.20g; its legacy CRT emits 17 significant digits.
fn native_number_text(n: f64) -> String {
    if n.is_nan() { return "-1.#IND".into(); }
    if n.is_infinite() { return if n.is_sign_negative() { "-1.#INF" } else { "1.#INF" }.into(); }
    if !n.is_finite() || n == 0.0 {
        return n.to_string();
    }
    let scientific = format!("{n:.16e}");
    let (mantissa, exp) = scientific.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if !(-4..20).contains(&exp) {
        return format!(
            "{}e{}{abs:03}",
            mantissa.trim_end_matches('0').trim_end_matches('.'),
            if exp < 0 { "-" } else { "+" },
            abs = exp.unsigned_abs()
        );
    }
    let text = format!("{n:.places$}", places = (16 - exp).max(0) as usize);
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        text
    }
}

impl Value {
    fn numeric(n: f64) -> Self { Self::Number(Number::host(n)) }
    fn real(n: f64) -> Self { Self::Number(Number::Real(n)) }
    fn integer(n: i64) -> Self { Self::Number(Number::Integer(n)) }
    fn arithmetic_number(&self) -> Result<Number, Fault> {
        if let Some((_, oid)) = self.document_identity() { return Ok(Number::Integer(oid as i64)); }
        match self {
            Self::Number(n) => Ok(*n),
            Self::Scalar(n) => n.integer(),
            Self::Null => Ok(Number::Integer(0)),
            Self::RegistryKey(_) | Self::RegistryValue(_) | Self::OleArray(_) | Self::Mail(_) => Err(Fault::api(7002, "Object is not numeric")),
            Self::StoredField(f) => f.value()?.arithmetic_number(),
            Self::WritableField(f) => f.value()?.arithmetic_number(),
            Self::Date(d) => Ok(Number::host(d.borrow().millis)),
            Self::Document(oid, _, _) => Ok(Number::Integer(*oid as i64)),
            Self::EditDocument(d) => Ok(Number::Integer(d.borrow().oid as i64)),
            _ => Err(Fault::Script(Value::ScriptException("Invalid numeric operand".into()))),
        }
    }
    fn text(&self) -> String {
        if let Some(name) = class::name(self) { return name; }
        if let Some((_, oid)) = self.document_identity() { return oid.to_string(); }
        match self {
            Self::EditDocument(d) => d.borrow().oid.to_string(),
            Self::WritableField(f) => f.snapshot().map(|f| f.display).unwrap_or_default(),
            Self::Document(oid, _, _) => oid.to_string(),
            Self::StoredField(field) => field.display.clone(),
            Self::Volume(_, v) => super::path::volume_file_name(&v.name),
            Self::DirStat(e) => e.name.clone(),
            Self::ReadStream(s) => match s.properties.borrow().get("\0file_name") {
                Some(Value::String(name)) => name.to_string(),
                _ => "[function]".into(),
            },
            Self::File(p) | Self::DirectoryProbe(p) => p.name.clone(),
            Self::LogFile(p) => p.name.clone(),
            Self::FilePath(s) => super::path::file_path_text(&s.borrow()),
            Self::InetAddr(a) => a.first(),
            Self::Null | Self::ObjectOrder(_) | Self::NodeParent(_) => "".into(),
            Self::Array(_) | Self::Arguments(_) | Self::OleArray(_) => String::new(),
            Self::Function(f) => if f.activation_args.is_some() { String::new() } else {
                f.name.clone().or_else(|| f.properties.borrow().get("\0name").map(Value::text)).unwrap_or_default()
            },
            Self::Xml(object) => xml_ole::string_value(object),
            Self::HashedData(_) => "ICPHashedData2".into(),
            Self::Bool(b) => if *b { "True" } else { "False" }.into(),
            Self::Number(Number::Integer(n)) => n.to_string(),
            Self::Number(Number::Real(n)) => native_number_text(*n),
            Self::Scalar(n) => n.text(),
            Self::Decimal(n) => n.ks_text(),
            Self::ApiException(102, _) => "Unknown error".into(),
            Self::ApiException(7010, _) => "Unknown method".into(),
            Self::ApiException(7002, _) => "Type mismatch".into(),
            Self::ApiException(7075, s) => format!("OLE-automation error. {s}"),
            Self::String(s) => s.to_string(),
            Self::ScriptException(s) | Self::ApiException(_, s) => s.clone(),
            Self::Date(d) => d.borrow().local_text(),
            Self::Definition(_) => String::new(),
            Self::ReadOnlyObject(o) => o
                .borrow()
                .get("\0text")
                .map(Value::text)
                .unwrap_or_else(|| "[object Object]".into()),
            // Native Request.PathObject retains its directory properties but
            // renders as empty text: arxgiveout emits a query-relative URL.
            Self::Object(o) if matches!(o.borrow().get("\0typename"),
                Some(Self::String(kind)) if *kind.borrow().as_str() == *"BaseVirtualDir") => String::new(),
            _ => "[function]".into(),
        }
    }
    fn truth(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Number(n) => *n != 0.0 && !n.is_nan(),
            Self::Scalar(n) => n.truth(),
            // Native LongDouble is an object: a stored zero still exists.
            // Treating it as numeric false blanks money inputs on round-trip.
            Self::Decimal(_) => true,
            Self::String(s) => !s.borrow().is_empty(),
            _ => true,
        }
    }
    fn number(&self) -> Result<f64, String> {
        match self {
            Self::EditDocument(d) => Ok(d.borrow().oid as f64),
            Self::WritableField(f) => f.value().map_err(|e| e.to_string())?.number(),
            Self::Document(oid, _, _) => Ok(*oid as f64),
            Self::StoredField(field) => field.value().map_err(|e| e.to_string())?.number(),
            Self::Date(d) => Ok(d.borrow().millis),
            Self::Number(n) => Ok(n.as_f64()),
            Self::Scalar(n) => Ok(n.number()),
            Self::Decimal(n) => n.text().parse().map_err(|_| "invalid decimal".into()),
            Self::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            Self::Null => Ok(0.0),
            Self::String(s) => {
                let s = s.borrow();
                Ok(if s.trim().is_empty() { 0.0 } else { s.trim().parse().unwrap_or(f64::NAN) })
            }
            _ => Err("expected number".into()),
        }
    }
}
#[derive(Debug, Clone)]
enum Fault {
    Script(Value),
    Host(String),
    // Native KS can retain a pending try-return when finally returns again,
    // unwinding an additional call. This is control flow, not a catchable error.
    Return(Value, usize),
}
impl Fault {
    fn missing_method() -> Self {
        Self::api(7010, "Object doesn't have '' method")
    }
    fn api(code: u32, text: impl Into<String>) -> Self {
        Self::Script(Value::ApiException(code, text.into()))
    }
    // Both a deferred field lookup and a full read can follow a stale link.
    // KS handlers inspect Code and errText on the resulting Error object.
    fn record_not_found(oid: u32) -> Self {
        Self::api(603, format!("Record not found ({oid})"))
    }
}
impl From<String> for Fault {
    fn from(s: String) -> Self {
        Self::Host(s)
    }
}
impl From<&str> for Fault {
    fn from(s: &str) -> Self {
        Self::Host(s.into())
    }
}
impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Script(v) => write!(f, "KS throw: {}", v.text()),
            Self::Host(s) => f.write_str(s),
            Self::Return(_, _) => f.write_str("KS return outside execution boundary"),
        }
    }
}
enum Flow {
    Next,
    Return(Value),
    Break,
    Continue,
}
#[derive(Debug)]
pub enum OpenError {
    Api(u32, String),
    Schema(String),
    Io(String),
    Unsupported(String),
}
type Opener<'a> = Box<dyn Fn(&str, &[bool]) -> Result<crate::db::schema::Schema, OpenError> + 'a>;
pub struct Runtime<'a> {
    classes: class::State,
    office: Option<Box<workbook_host::Office>>,
    temp_commands: RefCell<workbook_host::TempFiles>,
    catalog_names: shared_state::CatalogNames,
    authenticating: bool,
    diagnostics: error_diagnostics::State,
    parsed_programs: HashMap<String, HashMap<String, Arc<Vec<Stmt>>>>,
    bytecode_programs: HashMap<Vec<u8>, Arc<Vec<Stmt>>>,
    bytecode_bytes: usize,
    parsed_program_count: usize,
    parsed_source_bytes: usize,
    profile_functions: bool,
    function_times: HashMap<String, (u64, u128, u128)>,
    function_children: Vec<u128>,
    numeric_arrays: array_search::NumericSearchCache,
    schema_fields: schema_iteration::Cache,
    string_patterns: string_pattern::Patterns,
    sql_properties: Rc<sql_properties::Results>,
    row_documents: document_instance::CursorDocuments,
    // Active lock owners, not an OID-wide view of uncommitted fields.
    document_edits: RefCell<HashMap<(u32, u32), document_write::Edit>>,
    defer_topic_filters: bool,
    history_callback: bool,
    document_write_allowed: bool,
    // A receipt can acknowledge one record. Its optional attachment additionally
    // binds the linked PDF and a local export queue entry for this letter.
    receipt_target: Option<(u16, u32)>,
    letter_attachment: Option<letter_receipt::Attachment>,
    bras_export_allowed: bool,
    export_stage: RefCell<bras_export::Workspace>,
    schedule_export_allowed: bool,
    kod_snapshot_loaded: bool,
    scheduled_request: bool,
    registration_write_allowed: bool,
    attachment_write_allowed: bool,
    maintenance_allowed: bool,
    maintenance_upload: RefCell<Option<maintenance::Export>>,
    package_import: Option<maintenance::Import>,
    archive_access: archive::Access,
    exchange_access: exchange::Access,
    context_marks: HashMap<(u32, u32, usize), context_mark::Pattern>,
    rich_context_marks: HashMap<usize, (Rc<RefCell<form_doc::RichText>>, context_mark::Pattern)>,
    form_annotation_depth: usize,
    dbhost: Option<RefCell<Box<dyn super::database::DatabaseHost + 'a>>>,
    dbobjects: RefCell<HashMap<u32, Object>>,
    registry: Option<crate::db::registry::Registry>,
    settings_edit: Option<system_settings::Settings>,
    // Host properties lag behind RegistryRoot during a request. Preserve
    // the view from which they were built, including subsequently erased keys.
    settings_view: Option<crate::db::registry::Registry>,
    settings_generation: u64,
    startup_registry_defaults: bool,
    registry_write_allowed: bool,
    registry_overlay: Option<(crate::db::registry::Registry, crate::db::writer::registry::Transaction)>,
    pub(crate) settings_revision: String,
    documents: Option<Documents<'a>>,
    data_root: Option<String>,
    preview_request: Option<crate::deletion_preview::Request>,
    log_root: Option<std::path::PathBuf>,
    #[cfg(windows)]
    last_log: RefCell<Option<Arc<file_access::WriteFile>>>,
    opener: Option<Opener<'a>>,
    closure_cells: RefCell<Vec<std::rc::Weak<RefCell<HashMap<String, Value>>>>>,
    document_cells: RefCell<Vec<std::rc::Weak<RefCell<HashMap<String, Value>>>>>,
    attribute: Option<Box<dyn Fn(u32, &str) -> Result<u16, String> + 'a>>,
    with_objects: Vec<Value>,
    calls: Vec<CallFrame>,
    query: Option<Query<'a>>,
    pub scheduler: super::scheduler::Scheduler,
    scheduled_job: Option<web_request::ScheduledJob>,
    http_replica: bool,
    replica_startup: bool,
    replica_signals: HashMap<String, std::sync::Weak<super::signal::Signal>>,
    shared_globals: shared_state::Binding,
    shared_graph: Option<Rc<shared_graph::Local>>,
    mutex_handles: Vec<std::sync::Weak<super::mutex::NamedMutex>>,
    config: Option<Object>,
    caught: Vec<Value>,
    loader: Option<Loader<'a>>,
    include_depth: usize,
    scopes: Vec<Object>,
    output: String,
    http_stream: Option<crate::server::streaming::Producer>,
    binary_output: Option<Vec<u8>>,
    rtf_styles: RefCell<Option<Value>>,
    steps: usize,
    path_state: Option<path_settings::DirectoryState>,
    instruction_limit: Option<usize>,
    eval_depth: usize,
    pub path: String,
    http_output: Object,
    http_committed: Option<(u16, Vec<(String, String)>)>,
    script_failed: bool,
    http_input: Value,
    request_parameters: std::collections::HashSet<String>,
    user_scope: Option<u32>,
    identity_bindings: Vec<(String, Option<Value>)>,
    profile: Option<(std::time::Instant, usize)>,
    output_stream: Option<Rc<InputStream>>,
    request_baseline: Option<(HashMap<String, Value>, Object, HashMap<String, Value>)>,
}
impl<'a> Runtime<'a> {
    pub fn new(path: &str) -> Self {
        let mut global = HashMap::new();
        let classes = class::State::new();
        global.insert(class::ROOT.into(), classes.root());
        global.insert(
            "this".into(),
            Value::Object(Rc::new(RefCell::new(HashMap::from([(
                "\0typename".into(),
                Value::String("BaseVirtualDir".into()),
            )])))),
        );
        Self {
            classes,
            office: None,
            temp_commands: Default::default(),
            diagnostics: Default::default(),
            catalog_names: Default::default(),
            authenticating: false,
            parsed_programs: HashMap::new(),
            bytecode_programs: HashMap::new(),
            bytecode_bytes: 0,
            parsed_program_count: 0,
            parsed_source_bytes: 0,
            profile_functions: std::env::var_os("KODEKS_PROFILE").is_some_and(|v| v == "1"),
            function_times: HashMap::new(),
            function_children: Vec::new(),
            numeric_arrays: Default::default(),
            schema_fields: Default::default(),
            string_patterns: Default::default(),
            sql_properties: Default::default(),
            row_documents: Default::default(),
            document_edits: Default::default(),
            defer_topic_filters: false,
            history_callback: false,
            document_write_allowed: false,
            receipt_target: None,
            letter_attachment: None,
            bras_export_allowed: false,
            export_stage: RefCell::default(),
            schedule_export_allowed: false,
            kod_snapshot_loaded: false,
            scheduled_request: false,
            registration_write_allowed: false,
            attachment_write_allowed: false,
            maintenance_allowed: false,
            maintenance_upload: RefCell::new(None),
            package_import: None,
            archive_access: archive::Access::default(),
            exchange_access: exchange::Access::default(),
            context_marks: Default::default(),
            rich_context_marks: Default::default(),
            form_annotation_depth: 0,
            dbhost: None,
            dbobjects: RefCell::new(HashMap::new()),
            registry: None,
            settings_edit: None,
            settings_view: None,
            settings_generation: 0,
            startup_registry_defaults: false,
            registry_write_allowed: false,
            registry_overlay: None,
            settings_revision: String::new(),
            documents: None,
            data_root: None,
            preview_request: None,
            log_root: crate::runtime_logs::configured_root(),
            #[cfg(windows)]
            last_log: RefCell::new(None),
            opener: None,
            closure_cells: RefCell::new(Vec::new()),
            document_cells: RefCell::new(Vec::new()),
            attribute: None,
            with_objects: Vec::new(),
            calls: Vec::new(),
            query: None,
            scheduler: Default::default(),
            scheduled_job: None,
            http_replica: false,
            replica_startup: false,
            replica_signals: HashMap::new(),
            shared_globals: Default::default(),
            shared_graph: None,
            mutex_handles: Vec::new(),
            config: None,
            caught: Vec::new(),
            loader: None,
            include_depth: 0,
            scopes: vec![Rc::new(RefCell::new(global))],
            output: String::new(),
            http_stream: None,
            binary_output: None,
            rtf_styles: RefCell::new(None),
            steps: 0,
            path_state: None,
            instruction_limit: None,
            eval_depth: 0,
            path: path.into(),
            http_output: Rc::new(RefCell::new(HashMap::new())),
            http_committed: None,
            script_failed: false,
            http_input: InputStream::value(&[]),
            request_parameters: std::collections::HashSet::new(),
            user_scope: None,
            identity_bindings: Vec::new(),
            profile: None,
            output_stream: None,
            request_baseline: None,
        }
    }
    pub fn with_application_config(
        mut self,
        config: &std::collections::BTreeMap<String, crate::db::ConfigValue>,
    ) -> Self {
        let fields = config
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    match v {
                        crate::db::ConfigValue::Text(s) => Value::String(s.clone().into()),
                        crate::db::ConfigValue::Integer(n) => Value::numeric(*n as f64),
                        crate::db::ConfigValue::Invalid(s) => Value::Unavailable(s.clone()),
                    },
                )
            })
            .collect();
        self.scopes[0].borrow_mut().insert(
            "Application".into(),
            Value::Application(Rc::new(RefCell::new(HashMap::new()))),
        );
        self.config = Some(Rc::new(RefCell::new(fields)));
        self
    }
    pub fn with_data_root(mut self, path: &str) -> Self {
        self.data_root = Some(super::path::script_path(path));
        self
    }
    fn database(schema: Option<Arc<crate::db::schema::Schema>>, scope: u32) -> Value {
        // Hosted databases resolve Struct from their current mount set.
        // The fallback schema is only needed by the standalone opener.
        Value::Database(Rc::new(RefCell::new(HashMap::from([
            ("\0scope".into(), Value::numeric(scope as f64)),
            ("Struct".into(), schema.map_or(Value::Null, schema_view::View::root)),
        ]))))
    }
    fn materialize_reference_join(&mut self, oid:u32, scope:u32, out:&Object, cascade:bool, all:bool, table:bool) -> Result<bool, Fault> {
        let request = self.preview_request.clone();
        let cached = request.as_ref().filter(|r|!r.token.is_empty());
        let mut html = String::new();
        let ids = if let Some(request) = cached.filter(|_| table) {
            if let Some(job) = request.job().filter(|j| j.oid==oid && j.scope==scope && j.cascade==cascade && j.all==all) {
                let (ids,controls) = job.page(request); html=controls; ids
            } else {
                html="<tr><td colspan=4>Срок хранения предварительного списка истёк или параметры изменились. Снимите и снова установите галку «Дополнительная информация», чтобы построить список заново.</td></tr>".into();
                Vec::new()
            }
        } else {
            if table { self.write(&format!("<tr id=\"codex-preview-building-{oid}\"><td colspan=\"4\">Подготавливается полный список связанных объектов…</td></tr>"))?; }
            let host = self.dbhost.as_ref().ok_or("Deletion preview requires database")?.borrow();
            let Some(ids) = host.reverse_link_closure(scope,oid,cascade,all)? else { return Ok(false); };
            if table && ids.len()>1000 {
                let request = request.as_ref().ok_or("Authenticated preview request is absent")?;
                let job = request.save(ids,oid,scope,cascade,all)?;
                let (ids,controls) = job.page(request); html=controls; ids
            } else { ids }
        };
        if table { self.write(&format!("<script>(function(){{var p=document.getElementById('codex-preview-building-{oid}');if(p)p.remove();}})();</script>"))?; }
        if !html.is_empty() { self.write(&html)?; }
        self.dbhost.as_ref().ok_or("Deletion preview requires database")?.borrow().prepare_cursor(scope,&ids)?;
        // KS passes the destination array by reference. Keep any aliases,
        // and do not publish a partial result on cancellation or read error.
        self.numeric_arrays.invalidate(out);
        let mut array = out.borrow_mut();
        array.reserve(ids.len());
        array.insert("length".into(), Value::numeric(ids.len() as f64));
        for (i, id) in ids.into_iter().enumerate() {
            array.insert(i.to_string(), Value::numeric(id as f64));
        }
        Ok(true)
    }
    pub fn with_schema(self, schema: crate::db::schema::Schema) -> Self {
        if let Value::Object(o) = &self.scopes[0].borrow()["this"] {
            let db = Self::database(Some(Arc::new(schema)), 0);
            if let Value::Database(o) = &db {
                self.dbobjects.borrow_mut().insert(0, o.clone());
            }
            o.borrow_mut().insert("Base".into(), db);
        }
        self
    }
    pub fn with_directory_properties(
        self,
        properties: &std::collections::BTreeMap<String, crate::db::ConfigValue>,
    ) -> Self {
        if let Value::Object(o) = &self.scopes[0].borrow()["this"] {
            for (k, v) in properties {
                if k == "Base" {
                    continue;
                }
                let v = match v {
                    crate::db::ConfigValue::Text(s) => Value::String(s.clone().into()),
                    crate::db::ConfigValue::Integer(n) => Value::numeric(*n as f64),
                    crate::db::ConfigValue::Invalid(s) => Value::Unavailable(s.clone()),
                };
                o.borrow_mut().insert(k.clone(), v);
            }
        }
        self
    }
    pub fn with_database_host(mut self, host: impl super::database::DatabaseHost + 'a) -> Self {
        self.dbhost = Some(RefCell::new(Box::new(host)));
        self
    }
    fn db_scope(o: &Object) -> Result<u32, Fault> {
        match o.borrow().get("\0scope") {
            Some(Value::Number(n)) => Ok(n.as_f64() as u32),
            _ => Err("DataBase identity missing".into()),
        }
    }
    // Document.Base returns a fresh wrapper for the existing database.
    // The schema and numeric scope stay shared, whereas identity checks on
    // wrappers are observable from KS.
    fn document_base(&self, scope: u32) -> Result<Value, Fault> {
        let Value::Database(db) = self.database_for(scope)? else { unreachable!() };
        let fields = db.borrow().clone();
        Ok(Value::Database(Rc::new(RefCell::new(fields))))
    }
    fn database_for(&self, scope: u32) -> Result<Value, Fault> {
        self.synchronize_shared_database(scope)?;
        if let (Some(local), Some(db)) = (&self.shared_graph, &self.dbhost) {
            if let Some(scope) = db.borrow().export_scope(scope) { local.remember_scope(&scope)?; }
        }
        if let Some(o) = self.dbobjects.borrow().get(&scope) {
            return Ok(Value::Database(o.clone()));
        }
        if let Some(o) = self.shared_graph.as_ref().and_then(|local| local.known_database(scope)) {
            self.dbobjects.borrow_mut().insert(scope, o.clone());
            return Ok(Value::Database(o));
        }
        self.dbhost.as_ref().ok_or("DataBase host not configured")?
            .borrow().shared_schema(scope)?;
        let db = Self::database(None, scope);
        if let Value::Database(o) = &db {
            if let Some(local) = &self.shared_graph { local.remember_database(scope, o); }
            self.dbobjects.borrow_mut().insert(scope, o.clone());
        }
        Ok(db)
    }
    pub fn with_registry(mut self, registry: &crate::db::registry::Registry) -> Self {
        self.registry = Some(registry.clone());
        self.scopes[0]
            .borrow_mut()
            .insert("RegistryRoot".into(), registry_host::Key::value(Some(registry.root), true));
        self
    }
    pub fn parse_cached_named(&mut self, source: &str, name: &str) -> Result<Arc<Vec<Stmt>>, String> {
        // Cache syntax only. Functions and their captured request/document
        // environments are still created on every execution.
        if let Some(ast) = self.parsed_programs.get(name).and_then(|by_source| by_source.get(source)) {
            return Ok(ast.clone());
        }
        let ast = match parser::parse_named(source, name) {
            Ok(ast) => Arc::new(ast),
            Err(e) => {
                self.diagnostic_syntax(source, name, e.offset);
                return Err(format!("KS syntax: {e}"));
            }
        };
        if source.len() <= 1024 * 1024 {
            if self.parsed_program_count >= 256
                || self.parsed_source_bytes + source.len() > 4 * 1024 * 1024
            {
                self.parsed_programs.clear();
                self.parsed_source_bytes = 0;
                self.parsed_program_count = 0;
            }
            self.parsed_source_bytes += source.len();
            self.parsed_program_count += 1;
            self.parsed_programs.entry(name.into()).or_default().insert(source.into(), ast.clone());
        }
        Ok(ast)
    }
    fn load_program(&mut self, ast: &[Stmt]) -> Result<(), Fault> {
        match self.list(ast) {
            Ok(Flow::Next | Flow::Return(_)) | Err(Fault::Return(..)) => Ok(()),
            Err(error) => Err(error),
            _ => Err("break/continue outside loop".into()),
        }
    }
    fn assign(&mut self, target: &Expr, v: Value) -> Result<(), Fault> {
        match target {
            Expr::Name(n) => {
                self.set(n, v)?;
                Ok(())
            }
            Expr::Member(b, k) => {
                let obj = self.eval(b)?;
                let key = self.expression_key(&obj, k)?;
                self.assign_member(obj, key, v)
            }
            _ => Err("invalid assignment target".into()),
        }
    }
    fn assign_member(&mut self, obj: Value, key: String, v: Value) -> Result<(), Fault> {
        if matches!(&obj, Value::Native(n) if n=="Shell") || matches!(&obj, Value::ReadOnlyObject(o) if shell_host::kind(o).is_some()) {
            return Err(Fault::api(7010, ""));
        }
        if matches!(&obj, Value::Native(n) if matches!(n.as_str(), "String" | "Number" | "Boolean" | "Array")) { return Ok(()); }
        if class::is_meta(&obj) { return Err(Fault::api(7010, "")); }
        if let Some(target) = packing_vars::target(&obj, &key)? {
            return self.assign_member(Value::Object(target),key,v);
        }
        if let Some(target) = self.classes.target(&obj, &key)? {
            return self.assign_member(target, key, v);
        }
        if let Value::Host(handle) = &obj {
            return self.sql_properties.assign(handle, key, v);
        }
        let class = class::name(&obj);
        if class.as_deref() == Some("number") || (class.is_some() && matches!(key.as_str(), "prototype" | "constructor")) { return Ok(()); }
        if let Value::EditDocument(d)=&obj { self.synchronize_shared_database(d.borrow().scope)?; }
        if let Value::WritableField(f)=&obj { self.synchronize_shared_database(f.doc.borrow().scope)?; }
        let document_properties = obj.document_properties().or_else(|| match &obj {Value::ReadStream(s)=>Some(s.properties.clone()),_=>None});
        let tracked = match &obj { Value::Object(o) | Value::Array(o) | Value::OleArray(o) | Value::Document(_, _, o) => Some(o), Value::Function(f)=>Some(&f.properties), _ => document_properties.as_ref() };
        let mutation = shared_graph::Mutation::begin(tracked, Some(&key))?;
        let result = self.assign_member_inner(obj, key, v);
        let result = mutation.finish(result);
        if class.is_some() { self.classes.changed(); }
        result
    }
    fn assign_member_inner(&mut self, obj: Value, key: String, v: Value) -> Result<(), Fault> {
        // In KS the variable of catch can replace an outer binding.
        // Exception values ignore assignments to additional properties.
        if matches!(&obj, Value::ApiException(..) | Value::ScriptException(_)) {return Ok(());}
        if let (Some(office), Value::Object(target)) = (&mut self.office, &obj) {
            if key.eq_ignore_ascii_case("Value") {
                office.set_value(target, &v)?;
            }
        }
        if let Value::Mail(handle) = &obj { return handle.set(&key, v); }
        if key == "UpdateFlag" && obj.document_properties().is_some() {
            return document_view::set_update_flag(&obj,&v);
        }
        if let Value::OleArray(array) = &obj { ole_array::set(array, &key, v); return Ok(()); }
        if let Value::Document(oid, scope, props) = &obj {
            if key == "NumDoc" || props.borrow().contains_key("\0read_draft") {
                return self.edit_set(self.stored_draft(*oid, *scope, props.clone())?, &key, v);
            }
        }
        if let Value::HashedData(object) = &obj {
            return hashed_data::set_property(object, &key, &v);
        }
        if let Value::Xml(object) = &obj {
            return self.xml_set_property(object, &key, v);
        }
        // K5 accepts property assignment on boxed scalar values without
        // changing the scalar. The participant form submits case as a number,
        // while its KS normalizes case.oid before accepting either form.
        if matches!(obj, Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Scalar(_) | Value::Date(_)) {
            return Ok(());
        }
        if let Value::Function(f) = &obj {
            if f.activation_args.is_some() { return Ok(()); }
            if key != "prototype" && !key.starts_with('\0') {
                if let Some(Value::Object(prototype)) = f.properties.borrow().get("prototype") {
                    if prototype.borrow().len() >= 10000 {
                        return Err("function property limit".into());
                    }
                    let prototype = prototype.clone();
                    return self.assign_member(Value::Object(prototype), key, v);
                }
            }
        }
        if matches!(&obj, Value::File(_) | Value::LogFile(_)) {
            if key != "CharSet" {
                return Err("file stream property is read-only".into());
            }
            let charset = v.text().to_lowercase();
            if !matches!(charset.as_str(), "windows-1251" | "utf-8") {
                return Err("unsupported input stream charset".into());
            }
            match &obj {
                Value::File(file) => file.set("CharSet",Value::String(charset.into()))?,
                Value::LogFile(file) => *file.charset.borrow_mut() = charset,
                _ => unreachable!(),
            }
            return Ok(());
        }
        let v = if key == "List" && matches!(&obj, Value::Object(o) if o.borrow().contains_key("SetContextString")) {
            self.form_list_value(v)?
        } else if key == "Format" && matches!(&obj, Value::Object(o) if o.borrow().contains_key("\0text_object")) {
            // TextObject.Format is a WORD, including when KS assigns a
            // wider integer constant from a compiled form.
            Value::integer(i64::from(v.number()? as i64 as u16))
        } else { v };
        if let Value::TempDocument(doc) = &obj {
            if key == "NumDoc" {
                let oid = document_instance::oid(&v)?;
                let props = doc.borrow().properties.clone();
                let read = props.borrow().get("\0read_draft").cloned();
                if let Some(Value::EditDocument(d)) = read { return self.edit_set(d, &key, v); }
                let value = props.borrow().get("\0scalar_draft").cloned();
                let scalar = match value {
                    Some(Value::EditDocument(d)) => d,
                    _ => {
                        let Value::EditDocument(d) = self.new_edit_document_in(0)? else {unreachable!()};
                        props.borrow_mut().insert("\0scalar_draft".into(),Value::EditDocument(d.clone()));
                        d
                    }
                };
                scalar.borrow_mut().set_identity_link(oid);
                props.borrow_mut().insert(key, Value::integer(oid as i64));
                return Ok(());
            }
            if document_instance::builtin(&key) && !matches!(key.as_str(), "Area" | "NumDoc") { return Ok(()); }
            if doc.borrow().properties.borrow().len() >= 10000 { return Err("Document member limit".into()); }
            doc.borrow().properties.borrow_mut().insert(key, v);
            return Ok(());
        }
        if matches!(obj, Value::Definition(_)) { return Err(Fault::api(7010, "")); }
        if matches!(obj, Value::RegistryKey(_) | Value::RegistryValue(_)) { return Err(Fault::api(7010, "Registry properties are read-only")); }
        if let Value::ReadOnlyObject(o)=&obj {
            if record_list::is_condition(o) { return Err(Fault::api(7010, "")); }
            if o.borrow().contains_key("\0cssrule") {return Err(Fault::api(7012,""));}
            if self.settings_edit.is_some(){return self.assign_config_setting(o,&key,v);}
        }
        if let Value::Arguments(o) = &obj {
            // Native dispatch ID 2001 reads length; assigning it writes slot
            // 2001, growing the argument vector, rather than resizing to v.
            let key = if key == "length" { "2001" } else { &key };
            if let Ok(index) = key.parse::<u32>() {
                let length = index.checked_add(1).ok_or("KS argument index overflow")?;
                let mut map = o.borrow_mut();
                if length as f64 > map["length"].number()? {
                    map.insert("length".into(), Value::integer(length as i64));
                }
                map.insert(key.into(), v);
            }
            return Ok(());
        }
        match obj{Value::EditDocument(d)=>self.edit_set(d,&key,v),Value::WritableField(f)=>self.writable_set(f,&key,v),Value::List(l)=>self.list_set(&mut l.borrow_mut(), &key, v),Value::Array(o)=>{
 self.numeric_arrays.invalidate(&o);
 let mut map=o.borrow_mut();
 // Native Array ignores writes to length and arbitrary named properties.
 if let Ok(index)=key.parse::<usize>(){if index.to_string()==key{if index>=u32::MAX as usize{return Err("KS array index limit".into());}let old=map.get("length").unwrap().number()? as usize;if index>=old{map.insert("length".into(),Value::numeric((index+1) as f64));}map.insert(key,v);}}Ok(())},Value::Document(oid,scope,props)=>{if key=="Area" && self.document_write_allowed {return self.assign_stored_area(oid,scope,props.clone(),&v);}let o=props;if o.borrow().len()>10000{return Err("document member limit".into());}o.borrow_mut().insert(key,v);Ok(())},Value::TempDocument(d)=>{if !matches!(key.as_str(),"Area"|"NumDoc"){return Err("unsupported temporary document property".into());}d.borrow().properties.borrow_mut().insert(key,v);Ok(())},Value::Function(f)=>{if f.properties.borrow().len()>=10000{return Err("function property limit".into());}f.properties.borrow_mut().insert(key,v);Ok(())},Value::ReadStream(s)=>s.set_property(&key,v),Value::HttpOutput=>{if self.http_output.borrow().len()>=64{return Err("HTTP header limit".into());}self.http_output.borrow_mut().insert(key,v);Ok(())},Value::StoredField(_)=>Err(Fault::api(658,"Document must be locked before editing")),Value::ReadOnlyObject(_)=>Err("Application.Config writes require the native registry writer; source volumes remain read-only".into()),Value::Object(o)|Value::Application(o)=>{
    let mut fields=o.borrow_mut();
    if fields.len()>10000 && !fields.contains_key(&key) {return Err("KS object member limit".into());}
    object_slots::insert(&mut fields,key,v);
    Ok(())
},Value::Null=>Err(Fault::api(7010,"")),_=>Err("property assignment requires an object".into())}
    }
    fn read_document(&self, oid: u32, scope: u32) -> Result<crate::db::fields::Record, Fault> {
        self.synchronize_shared_database(scope)?;
        (if let Some(host) = &self.dbhost {
            host.borrow().read(scope, oid)?
        } else {
            if scope != 0 {
                return Err("independent DataBase host not configured".into());
            }
            self.documents
                .as_ref()
                .ok_or("Document reader is not configured")?(oid)?
        })
        .ok_or_else(|| Fault::record_not_found(oid))
    }
    fn document_metadata(
        &self,
        oid: u32,
        scope: u32,
    ) -> Result<crate::db::fields::RecordMetadata, Fault> {
        // Unsaved fields belong to a Document instance, never to an OID read.
        // The metadata type cannot be saved as a full document.
        if self.dbhost.is_none() {
            return Ok((&self.read_document(oid, scope)?).into());
        }
        self.synchronize_shared_database(scope)?;
        self.dbhost
            .as_ref()
            .unwrap()
            .borrow()
            .metadata(scope, oid)?
            .ok_or_else(|| Fault::record_not_found(oid))
    }
    pub(crate) fn writable_volumes(&self) -> Result<Vec<super::database::Volume>, String> {
        let host = self.dbhost.as_ref().ok_or("Database missing")?.borrow();
        host.volumes(0)?
            .into_iter()
            .filter_map(|v| match host.volume_writable(0, v.id) {
                Ok(true) => Some(Ok(v)),
                Ok(false) => None,
                Err(e) => Some(Err(e)),
            })
            .collect()
    }
    pub fn read_loaded_document(
        &self,
        oid: u32,
    ) -> Result<Option<crate::db::fields::Record>, String> {
        self.dbhost
            .as_ref()
            .ok_or("database host missing")?
            .borrow()
            .read(0, oid)
    }
    pub fn read_named_document(
        &self,
        name: &str,
    ) -> Result<Option<crate::db::fields::Record>, String> {
        self.dbhost
            .as_ref()
            .ok_or("database host missing")?
            .borrow()
            .named(0, name)
    }
    pub(crate) fn distribution_document(
        &self,
    ) -> Result<Option<crate::db::fields::Record>, String> {
        let host = self
            .dbhost
            .as_ref()
            .ok_or("database host missing")?
            .borrow();
        let schema = host.shared_schema(0)?;
        let area = schema
            .areas
            .get(&0)
            .ok_or("Служебная область отсутствует")?;
        let name = area.fields.get(&1).ok_or("Поле названия отсутствует")?;
        let quote = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let sql = format!(
            "SELECT OID FROM {} WHERE {}='Настройка распределения'",
            quote(&area.name),
            quote(&name.name)
        );
        let ids = host.query(0, &sql)?;
        match ids.as_slice() {
            [] => Ok(None),
            [oid] => host.read(0, *oid),
            _ => Err("В базе несколько документов «Настройка распределения»".into()),
        }
    }
    pub(crate) fn allow_document_writes(&mut self, allowed: bool) {
        self.document_write_allowed = allowed;
    }
    fn execute_document(
        &mut self,
        oid: u32,
        scope: u32,
        attr: u16,
        context: Option<Value>,
    ) -> Result<Value, Fault> {
        if self.include_depth >= 32 {
            return Err("Document.Execute recursion limit".into());
        }
        let mut job = web_request::JobAccess::default();
        let mut source_name = format!("Document({oid}, context={scope}).Execute({attr})");
        let ast = if self.dbhost.is_some() {
            let rec = self.read_document(oid, scope)?;
            if !rec.fields.iter().any(|f| f.compiled_code(attr).is_some() || (f.id == attr && f.wire_type == 4)) { return Ok(Value::Null); }
            if let Some(name) = rec.string(1) { source_name.push_str(&format!(" {}", crate::db::decode(name))); }
            if self.scheduled_request && scope == 0 && attr == 3 {
                if let Some(name) = rec.string(1) {
                    job = self.job_access(oid, &crate::db::decode(name));
                }
            }
            if std::env::var_os("KODEKS_TRACE").is_some_and(|s| s == "1") {
                eprintln!(
                    "KS DataBase({scope}) Document({oid}).Execute({attr}): {}",
                    rec.string(1).map(crate::db::decode).unwrap_or_default()
                );
            }
            // Optional classifier scripts may be absent; native Execute then
            // returns null. Selection of source/bytecode is shared with URLs
            // and startup, independent of the record's OID or application version.
            let Some(ast) = self.record_program(&rec, attr, &source_name)?
            else { return Ok(Value::Null); };
            ast
        } else {
            let source = self.loader
                .as_ref()
                .ok_or("Document.Execute requires database context")?(oid, attr)?;
            self.parse_cached_named(&source, &source_name)?
        };
        let previous_write = self.document_write_allowed;
        let previous_export = self.bras_export_allowed;
        let previous_transfer = self.exchange_access.scheduled;
        self.bras_export_allowed |= job.export;
        self.exchange_access.scheduled |= job.transfer;
        self.document_write_allowed |= job.write || job.export;
        let result = self.execute_in_context(
            Some(context.unwrap_or_else(|| self.document(oid, scope))),
            |runtime| runtime.list(&ast),
        );
        self.document_write_allowed = previous_write;
        self.bras_export_allowed = previous_export;
        self.exchange_access.scheduled = previous_transfer;
        result.map_err(|e| match e {
            Fault::Host(s) => Fault::Host(format!("Document({oid}).Execute({attr}): {s}")),
            e => e,
        })
    }
    fn execute_in_context(
        &mut self,
        context: Option<Value>,
        run: impl FnOnce(&mut Self) -> Result<Flow, Fault>,
    ) -> Result<Value, Fault> {
        if self.include_depth >= 32 {
            return Err("Document.Execute recursion limit".into());
        }
        // Execute has its own transient variables. Only unqualified assignments
        // and named function declarations are published to the directory.
        // The supplied object is `this`, not a lexical scope or an export bag.
        let target = context.unwrap_or(
            self.scopes[0]
                .borrow()
                .get("this")
                .cloned()
                .ok_or("global context missing")?,
        );
        // Strings, arrays, dates and other host objects are valid KS receivers;
        // scalar numbers, booleans and null are not dispatch contexts.
        if matches!(target, Value::Null | Value::Bool(_) | Value::Number(_)) {
            return Err(Fault::api(7002, "Invalid Document.Execute context"));
        }
        self.include_depth += 1;
        let scope = Rc::new(RefCell::new(HashMap::from([
            ("this".into(), target),
            ("\0execute_locals".into(), Value::Bool(true)),
        ])));
        let context_scopes = vec![self.scopes[0].clone(), scope];
        let old = std::mem::replace(&mut self.scopes, context_scopes);
        let old_with = std::mem::take(&mut self.with_objects);
        let result = run(self);
        self.scopes = old;
        self.with_objects = old_with;
        self.include_depth -= 1;
        match result? {
            Flow::Return(v) => Ok(v),
            Flow::Next => Ok(Value::Null),
            _ => Err("invalid control flow in document".into()),
        }
    }
    fn synchronized_lock(&self) -> Result<super::mutex::NamedMutex, Fault> {
        let name = format!("codex-KS-synchronized:{}", self.data_root.as_deref().unwrap_or(""));
        let lock = super::mutex::NamedMutex::new(&name)?;
        lock.acquire(None)?;
        Ok(lock)
    }
    // A value thrown explicitly is converted to an Error (668), even
    // "throw e" with a previously caught host exception. A bare throw and
    // throw null re-use the current exception, including its native code.
    fn throw_value(&mut self, value: Value) -> Result<Value, Fault> {
        if matches!(value, Value::Null) {
            if let Some(previous) = self.caught.last() {
                return Ok(previous.clone());
            }
        }
        let text = if matches!(value, Value::Signal(_)) {
            String::new()
        } else {
            self.concatenation_text(&value)?.unwrap_or_default()
        };
        Ok(Value::ScriptException(text))
    }
    fn tick(&mut self) -> Result<(), Fault> {
        self.steps = self.steps.saturating_add(1);
        if self.steps & 255 == 0 {
            crate::execution::check()?;
        }
        if self.profile_functions && self.steps % (64 * 1024 * 1024) == 0 {
            eprintln!(
                "KS progress: executed={}, active_calls={}, numeric_index_keys={}, output_bytes={}",
                self.steps,
                self.function_children.len(),
                self.numeric_arrays.indexed_values(),
                self.output.len()
            );
        }
        if let Some(limit) = self.instruction_limit.filter(|&limit| self.steps > limit) {
            Err(format!("KS instruction budget exceeded ({})", limit).into())
        } else {
            Ok(())
        }
    }
    pub fn finish_function_profile(&mut self) {
        #[cfg(ks_jit)]
        jit::report(self.steps);
        if !self.profile_functions {
            return;
        }
        self.finish_diagnostic_profile();
        eprintln!(
            "KS instruction profile: executed={}, limit={}",
            self.steps,
            self.instruction_limit
                .map_or_else(|| "unlimited".into(), |v| v.to_string())
        );
        let mut items = std::mem::take(&mut self.function_times)
            .into_iter()
            .collect::<Vec<_>>();
        items.sort_by_key(|(_, (_, _, exclusive))| std::cmp::Reverse(*exclusive));
        for (name, (calls, total, exclusive)) in items.into_iter().take(18) {
            eprintln!(
                "KS function profile: {name}, calls={calls}, total_us={total}, self_us={exclusive}"
            );
        }
    }
    pub fn instruction_count(&self) -> usize {
        self.steps
    }
    fn write(&mut self, s: &str) -> Result<(), Fault> {
        if let Some(stream) = &self.output_stream {
            let mut stream = stream.borrow_mut();
            if stream.closed {
                return Err("output stream closed".into());
            }
            let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(s);
            if bad {
                return Err("output stream encoding".into());
            }
            stream.insert_text(&bytes)?;
            return Ok(());
        }
        if let Some(bytes) = &mut self.binary_output {
            let (encoded, _, bad) = encoding_rs::WINDOWS_1251.encode(s);
            if bad {
                return Err("output cannot be encoded as Windows-1251".into());
            }
            if bytes.len() + encoded.len() > 16 * 1024 * 1024 {
                return Err("binary output size limit".into());
            }
            bytes.extend_from_slice(&encoded);
            return Ok(());
        }
        self.output
            .try_reserve(s.len())
            .map_err(|e| format!("KS output allocation: {e}"))?;
        self.output.push_str(s);
        if self.http_stream.as_ref().is_some_and(|stream| stream.ready(&self.output, s))
        {
            self.flush_http_stream()?;
        }
        Ok(())
    }
    fn write_filtered(&mut self, text: &str) -> Result<(), Fault> {
        let filter = self.http_output.borrow().get("Escape").cloned();
        let chars = self
            .http_output
            .borrow()
            .get("escapeStr")
            .map(Value::text)
            .unwrap_or_default();
        let Some(Value::Function(filter)) = filter else {
            return self.write(text);
        };
        let mut start = 0;
        for (at, ch) in text.char_indices() {
            if chars.contains(ch) {
                self.write(&text[start..at])?;
                self.invoke_bound_values(
                    filter.clone(),
                    &[Value::String(ch.to_string().into())],
                    Some(Value::HttpOutput),
                    "Output.Escape".into(),
                )?;
                start = at + ch.len_utf8();
            }
        }
        self.write(&text[start..])
    }
    fn get(&self, n: &str) -> Result<Value, Fault> {
        if let Some(value) = self.get_binding(n)? { return Ok(value); }
        match self.with_objects.last() {
            Some(object) => self.member(object.clone(), n.into()),
            None => Ok(Value::Null),
        }
    }
    // A present undefined binding still shadows the with receiver.
    fn get_binding(&self, n: &str) -> Result<Option<Value>, Fault> {
        for scope in self.scopes.iter().rev() {
            if self.scopes.len() > 1 && Rc::ptr_eq(scope, &self.scopes[0]) { continue; }
            shared_graph::refresh(scope)?;
            if let Some(v) = scope.borrow().get(n) {
                if Rc::ptr_eq(scope, &self.scopes[0]) && self.global_is_shared(n) {
                    if let Some(shared) = self.shared_globals.get(n)? { return Ok(Some(shared)); }
                }
                return Ok(Some(v.clone()));
            }
        }
        // Execute's explicit receiver is not an implicit lexical scope.
        if let Some(Value::Object(receiver)) = self.scopes.first()
            .filter(|_| self.scopes.len()>1 && !self.scopes.last().unwrap().borrow().contains_key("\0execute_locals"))
            .and_then(|s|s.borrow().get("this").cloned())
        {
            if let Some(value) = Self::property(&receiver, n)? {
                return Ok(Some(value));
            }
        }
        if self.scopes.len() > 1 {
            if let Some(value) = self.scopes[0].borrow().get(n) {
                if self.global_is_shared(n) {
                    if let Some(shared) = self.shared_globals.get(n)? { return Ok(Some(shared)); }
                }
                return Ok(Some(value.clone()));
            }
        }
        if self.global_is_shared(n) {
            if let Some(value)=self.shared_globals.get(n)? {return Ok(Some(value));}
        }
        // The directory's dynamic properties (e.g. report add-clause values)
        // are visible as globals while lexical locals still take precedence.
        // Libraries loaded into a queued Execute connection can add members
        // after its lexical scope was created. Retained functions must see
        // that same connection, even with a separate method receiver.
        if self.scheduled_request {
            for scope in self.scopes.iter().rev().skip(1) {
                if let Some(Value::Object(context)) = scope.borrow().get("this") {
                    if let Some(value) = Self::property(context, n)? { return Ok(Some(value)); }
                }
            }
        }
        if let Some(Value::Object(directory)) = self.scopes[0].borrow().get("this") {
            if let Some(value) = directory.borrow().get(n) {
                return Ok(Some(value.clone()));
            }
        }
        let value: Result<Value, Fault> = match n {
            "Shell" => Ok(Value::Native("Shell".into())),
            "RegistryRoot" => Err(format!("{n}: host binding not configured").into()),
            "DriverManager" => Ok(Value::Host(super::host::Handle::Manager)),
            "null" | "undefined" => Ok(Value::Null),
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            "StartProfile"
            | "replaceBkmarkCharsInRTF"
            | "StopProfile"
            | "escape"
            | "unescape"
            | "eval"
            | "parseInt"
            | "parseFloat"
            | "FromBase64"
            | "ToBase64"
            | "Output"
            | "SetOutput"
            | "Document"
            | "KodeksFormatRTFWriter"
            | "Array"
            | "Object"
            | "Math"
            | "KJSON"
            | "char"
            | "String"
            | "Number"
            | "Date"
            | "Boolean"
            | "InetConnection"
            | "CSSStyleSheet"
            | "toLog"
            | "Sleep"
            | "MkDir"
            | "RmDir"
            | "Unlink"
            | "FindOrCreateHashObject" => Ok(Value::Native(n.into())),
            // Look up the same exported Class objects as directory globals.
            // A visible but non-callable constructor is distinct from an
            // absent name, even though both calls raise code 7010.
            _ => return self.classes.global(n),
        };
        value.map(Some)
    }
    fn set(&mut self, n: &str, v: Value) -> Result<(), Fault> {
        // The 5.3 compiler propagates a var initializer's declaration mode into
        // anonymous bodies. Ordinary methods use assignment, not declaration.
        if self.scopes.last().unwrap().borrow().contains_key("\0local_assignments") {
            self.scopes.last().unwrap().borrow_mut().insert(n.into(), v);
            return Ok(());
        }
        for scope in self.scopes.iter().rev() {
            if self.scopes.len() > 1 && Rc::ptr_eq(scope, &self.scopes[0]) { continue; }
            shared_graph::refresh(scope)?;
            if scope.borrow().contains_key(n) {
                if Rc::ptr_eq(scope, &self.scopes[0]) && self.global_is_shared(n) {
                    self.shared_globals.set(n, &v)?;
                }
                let mutation=shared_graph::Mutation::begin(Some(scope),Some(n))?;
                scope.borrow_mut().insert(n.into(), v);
                return mutation.finish(Ok(()));
            }
        }
        {
            // Existing Connection properties are request bindings at both the
            // top level and inside a function. A deleted property is absent:
            // a later assignment creates an ordinary global, as in kodweb.
            let receiver = self.scopes.first().and_then(|scope| scope.borrow().get("this").cloned());
            if let Some(Value::Object(receiver)) = receiver {
                if Self::property(&receiver, n)?.is_some() {
                    return self.assign_member(Value::Object(receiver), n.into(), v);
                }
            }
        }
        if let Some(object) = self.with_objects.last().cloned() {
            if self.get_binding(n)?.is_none() {
                if self.with_has_property(&object, n)? {
                    return self.assign_member(object, n.into(), v);
                }
            }
        }
        if self.global_is_shared(n) { self.shared_globals.set(n, &v)?; }
        self.scopes[0].borrow_mut().insert(n.into(), v);
        Ok(())
    }
    fn hoist(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            let s = s.unlocated();
            let synchronized = matches!(s, Stmt::Synchronized(_));
            let s = if let Stmt::Synchronized(inner) = s {
                inner.unlocated()
            } else {
                s
            };
            if let Stmt::Block(body) = s {
                self.hoist(body);
            }
            if let Stmt::Function(n, args, b) = s {
                let body = if synchronized {
                    Arc::new(vec![Stmt::Synchronized(Box::new(Stmt::Block(
                        b.as_ref().clone(),
                    )))])
                } else {
                    b.clone()
                };
                let f = self.function(None, args.clone(), body, false, false);
                if let Value::Function(function) = &f {
                    function
                        .properties
                        .borrow_mut()
                        .insert("\0name".into(), Value::String(n.clone().into()));
                }
                let scope = self.scopes.last().unwrap();
                let scope = if scope.borrow().contains_key("\0execute_locals") {
                    &self.scopes[0]
                } else { scope };
                if self.request_baseline.is_some() && Rc::ptr_eq(scope,&self.scopes[0]) {
                    self.shared_globals.shadows.insert(n.clone());
                    // Named functions are bound before the first instruction.
                    // An existing HTTP property is the binding in this case:
                    // nested calls, this[name] and delete must see one slot.
                    // A var initializer still declares a separate lexical value.
                    if self.request_parameters.contains(n) {
                        let connection = scope.borrow().get("this").cloned();
                        if let Some(Value::Object(connection)) = connection {
                            if connection.borrow().contains_key(n) {
                                connection.borrow_mut().insert(n.clone(), f);
                                continue;
                            }
                        }
                    }
                }
                scope.borrow_mut().insert(n.clone(), f);
            }
        }
    }
    fn list(&mut self, stmts: &[Stmt]) -> Result<Flow, Fault> {
        self.hoist(stmts);
        for s in stmts {
            let f = self.stmt(s)?;
            if !matches!(f, Flow::Next) {
                return Ok(f);
            }
        }
        Ok(Flow::Next)
    }
    fn stmt(&mut self, s: &Stmt) -> Result<Flow, Fault> {
        if let Stmt::Located(span, inner) = s {
            let previous = self.diagnostics.location.replace(span.clone());
            let result = self.stmt_inner(inner);
            if let Err(error) = &result { self.diagnostic_fault(error); }
            self.diagnostics.location = previous;
            return result;
        }
        let result = self.stmt_inner(s);
        if let Err(error) = &result { self.diagnostic_fault(error); }
        result
    }
    fn stmt_inner(&mut self, s: &Stmt) -> Result<Flow, Fault> {
        self.tick()?;
        match s {
            Stmt::Located(_, _) => return self.stmt(s),
            Stmt::Compiled(program, entry) => return self.compiled(program, *entry),
            Stmt::With(e, body) => {
                let value = self.eval(e)?;
                self.enter_with(value)?;
                let r = self.stmt(body);
                self.with_objects.pop();
                return r;
            }
            Stmt::Synchronized(inner) => {
                if matches!(inner.unlocated(), Stmt::Function(..)) {
                    return Ok(Flow::Next);
                }
                // Several KS executors share the registry. In particular, the
                // native incoming-number allocator protects a read/set pair
                // with synchronized. A per-runtime lock would lose increments.
                let _lock = self.synchronized_lock()?;
                return self.stmt(inner);
            }
            Stmt::Empty | Stmt::Function(..) => {}
            Stmt::Expression(e) => {
                self.eval(e)?;
            }
            Stmt::Block(b) => return self.list(b),
            Stmt::Var(v) => {
                for (n, e) in v {
                    let val = if let Some(e) = e {
                        self.eval(e)?
                    } else {
                        Value::Null
                    };
                    self.declare(n.clone(), val);
                }
            }
            Stmt::Template(parts) => {
                for p in parts {
                    match p {
                        Part::Text(t) => self.write(t)?,
                        Part::Value(e) => {
                            let v = self.eval(e)?;
                            self.write_filtered(&v.text())?;
                        }
                        Part::LocatedValue(span, e) => {
                            let previous = self.diagnostics.location.replace(span.clone());
                            let result = (|| {
                                let v = self.eval(e)?;
                                self.write_filtered(&v.text())
                            })();
                            if let Err(error) = &result { self.diagnostic_fault(error); }
                            self.diagnostics.location = previous;
                            result?;
                        }
                    }
                }
            }
            Stmt::If(c, a, b) => {
                if self.eval(c)?.truth() {
                    return self.stmt(a);
                } else if let Some(b) = b {
                    return self.stmt(b);
                }
            }
            Stmt::Return(e) => {
                return Ok(Flow::Return(if let Some(e) = e {
                    self.eval(e)?
                } else {
                    Value::Null
                }))
            }
            Stmt::Break => return Ok(Flow::Break),
            Stmt::Continue => return Ok(Flow::Continue),
            Stmt::While(c, b) => {
                #[cfg(ks_jit)]
                let mut hot = jit::HotLoop::default();
                while self.eval(c)?.truth() {
                    match self.stmt(b)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                    #[cfg(ks_jit)]
                    if hot.source(self, s) { break; }
                }
            }
            Stmt::For(init, c, step, b) => {
                #[cfg(ks_jit)]
                let mut hot = jit::HotLoop::default();
                if let Some(i) = init {
                    self.stmt(i)?;
                }
                loop {
                    self.tick()?;
                    if let Some(c) = c {
                        if !self.eval(c)?.truth() {
                            break;
                        }
                    }
                    match self.stmt(b)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                    if let Some(e) = step {
                        self.eval(e)?;
                    }
                    #[cfg(ks_jit)]
                    if hot.source(self, s) { break; }
                }
            }
            Stmt::Throw(e) => {
                let value = self.eval(e)?;
                return Err(Fault::Script(self.throw_value(value)?));
            }
            Stmt::Rethrow => {
                if let Some(snapshot) = self.diagnostics.caught.last() {
                    self.diagnostics.fault = snapshot.clone();
                }
                return Err(Fault::Script(self.throw_value(Value::Null)?));
            }
            Stmt::Try(body, catch, finally) => {
                let mut caught = false;
                if let Some(handler) = catch {
                    self.diagnostics.discard_script_fault.push(
                        error_diagnostics::discards_exception(&handler.body));
                }
                let mut result = self.stmt(body);
                if catch.is_some() { self.diagnostics.discard_script_fault.pop(); }
                if let Err(Fault::Script(value)) = &result {
                    if let Some(parser::Catch {
                        name,
                        body: handler,
                        declare,
                    }) = catch
                    {
                        caught = true;
                        let value = match value {
                            Value::String(text) => Value::ScriptException(text.to_string()),
                            value => value.clone(),
                        };
                        // Restore the previous catch binding without creating a function scope.
                        let previous = self
                            .scopes
                            .last()
                            .unwrap()
                            .borrow_mut()
                            .insert(name.clone(), value.clone());
                        self.caught.push(value);
                        self.diagnostics.caught.push(self.diagnostics.fault.take());
                        result = self.stmt(handler);
                        self.diagnostics.caught.pop();
                        self.caught.pop();
                        if !declare {
                            let mut scope = self.scopes.last().unwrap().borrow_mut();
                            if let Some(old) = previous {
                                scope.insert(name.clone(), old);
                            } else {
                                scope.remove(name);
                            }
                        }
                    }
                }
                // Unsupported host behavior and exhausted budgets are fatal, never swallowed by finally.
                if matches!(result, Err(Fault::Host(_))) {
                    return result;
                }
                if let Some(cleanup) = finally {
                    let original = self.diagnostics.fault.take();
                    match self.stmt(cleanup) {
                        Ok(Flow::Next) => { self.diagnostics.fault = original; }
                        Ok(Flow::Break | Flow::Continue) if !caught || matches!(result,
                            Ok(Flow::Return(_)) | Err(_)) => {
                            self.diagnostics.fault = original;
                        }
                        returning @ (Ok(Flow::Return(_)) | Err(Fault::Return(..))) if !caught && matches!(result,
                            Ok(Flow::Return(_)) | Err(Fault::Return(..))) => {
                            let cleanup_depth = match returning { Err(Fault::Return(_, depth)) => depth, _ => 0 };
                            return match result {
                                Ok(Flow::Return(value)) => Err(Fault::Return(value, cleanup_depth + 1)),
                                Err(Fault::Return(value, depth)) => Err(Fault::Return(value, depth + cleanup_depth + 1)),
                                _ => unreachable!(),
                            };
                        }
                        other => return other,
                    }
                }
                return result;
            }
            Stmt::ForIn(binding, source, body) => {
                let mut keys = self.enumerate_source(source)?;
                if let Enumeration::Fields(cursor) = &mut keys {
                    cursor.plan(self, binding, source, body);
                }
                let target = match binding.unlocated() {
                    Stmt::Var(v) if v.len() == 1 && v[0].1.is_none() => {
                        self.scopes
                            .last()
                            .unwrap()
                            .borrow_mut()
                            .insert(v[0].0.clone(), Value::Null);
                        Expr::Name(v[0].0.clone())
                    }
                    Stmt::Expression(e) => e.clone(),
                    _ => return Err("unsupported for-in binding".into()),
                };
                while let Some(key) = keys.next(self, None)? {
                    self.tick()?;
                    self.assign(&target, key)?;
                    match self.stmt(body)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
            }
            Stmt::Do(body, condition) => {
                #[cfg(ks_jit)]
                let mut hot = jit::HotLoop::default();
                loop {
                    match self.stmt(body)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                    if !self.eval(condition)?.truth() {
                        break;
                    }
                    #[cfg(ks_jit)]
                    if hot.source(self, s) { break; }
                }
            },
            Stmt::Switch(expr, prelude, cases) => {
                let value = self.eval(expr)?;
                match self.list(prelude)? {
                    Flow::Next => {}
                    Flow::Break => return Ok(Flow::Next),
                    other => return Ok(other),
                }
                let mut first = None;
                let mut default = None;
                #[cfg(ks_jit)]
                let selected = jit::switch::source(self, &value, cases);
                #[cfg(not(ks_jit))]
                let selected: Option<Option<usize>> = None;
                if let Some(index) = selected {
                    first = index;
                } else {
                    for (i, (key, _)) in cases.iter().enumerate() {
                        if let Some(key) = key {
                            if field_equal(&value, &self.eval(key)?) {
                                first = Some(i);
                                break;
                            }
                        } else {
                            default = Some(i);
                        }
                    }
                }
                if let Some(start) = first.or(default) {
                    for (_, body) in &cases[start..] {
                        match self.list(body)? {
                            Flow::Next => {}
                            Flow::Break => break,
                            other => return Ok(other),
                        }
                    }
                }
            }
        }
        Ok(Flow::Next)
    }
    // A direct for-in on Struct needs only numeric area identifiers. Do
    // not allocate thousands of field wrappers which the loop cannot see.
    fn area_source(&self, base: &Value, key: &str) -> Result<Option<Arc<crate::db::schema::Schema>>, Fault> {
        if key != "Struct" || !matches!(base, Value::Database(_) | Value::Volume(..))
            || self.classes.member(base, key)?.is_some() { return Ok(None); }
        let host = self.dbhost.as_ref().ok_or("DataBase host not configured")?;
        let schema = match base {
            Value::Volume(scope, v) => {
                self.synchronize_shared_database(*scope)?;
                host.borrow().shared_volume_schema(*scope, v.id)
                    .map_err(|_| Fault::Script(Value::String("Volume is detached".into())))?
            }
            Value::Database(db) => {
                let scope = Self::db_scope(db)?;
                self.synchronize_shared_database(scope)?;
                host.borrow().shared_schema(scope)?
            }
            _ => unreachable!(),
        };
        Ok(Some(schema))
    }
    fn area_keys(schema: &crate::db::schema::Schema) -> Enumeration {
        Enumeration::Keys(schema.areas.keys().map(|&i| Value::integer(i64::from(i)))
            .collect::<Vec<_>>().into_iter())
    }
    fn enumerate_source(&mut self, source: &Expr) -> Result<Enumeration, Fault> {
        if let Expr::Member(base, key) = source {
            if matches!(&**key, Expr::String(s) if s == "Struct") {
                let object = self.eval(base)?;
                if let Some(schema) = self.area_source(&object, "Struct")? {
                    return Ok(Self::area_keys(&schema));
                }
                let key = Self::property_key(&object, Value::String("Struct".into()));
                return self.enumerate(self.member(object, key)?);
            }
        }
        let value = self.eval(source)?;
        self.enumerate(value)
    }
    fn enumerate(&mut self, value: Value) -> Result<Enumeration, Fault> {
        match &value {
            Value::Native(n) if n=="Shell" => return Ok(Enumeration::Unkeyed {steps:0}),
            Value::ReadOnlyObject(o) if shell_host::kind(o)==Some(shell_host::LIST)=>return Ok(shell_host::keys(o)),
            Value::ReadOnlyObject(o) if shell_host::kind(o)==Some(shell_host::LAYOUT)=>return Ok(Enumeration::Unkeyed{steps:0}),
            Value::Mail(_) => return Ok(Enumeration::Unkeyed {steps:0}),
            Value::StoredField(f) if f.data().wire_type != 4 => return Ok(Enumeration::Unkeyed {steps:0}),
            Value::WritableField(f) if f.kind()? != 4 => return Ok(Enumeration::Unkeyed {steps:0}),
            _ => {}
        }
        if let Value::ReadOnlyObject(area) = &value {
            if let Some(owner) = document_view::owner(area) {
                return Ok(Enumeration::DocumentFields { owner, next: 0 });
            }
            if record_list::is_condition(area) {
                return Ok(Enumeration::Unkeyed { steps: 0 });
            }
        }
        if let Value::Definition(view) = &value {
            if let Some(schema) = view.area_source() {
                return Ok(Self::area_keys(schema));
            }
            if let Some(cursor) = self.schema_fields.cursor(view) {
                return Ok(Enumeration::Fields(cursor));
            }
            return Ok(Enumeration::Unkeyed { steps: 0 });
        }
        if let Value::Array(o) | Value::OleArray(o) | Value::Object(o) = &value {shared_graph::refresh(o)?;}
        if let Value::Object(obj)=&value {
            if obj.borrow().contains_key("\0empty_rows"){
                return Ok(Enumeration::Array{object:obj.clone(),next:0});
            }
        }
        // Enumerate numeric positions, including holes, against the current
        // length. Growing an array inside the loop adds iterations in KS 5.3.
        // Keep a cursor, not a Vec with one allocation per empty position.
        if let Value::Array(object) | Value::OleArray(object) | Value::Arguments(object) = value {
            return Ok(Enumeration::Array { object, next: 0 });
        }
        if let Value::List(list) = value {
            return Ok(Enumeration::List { list, next: 0 });
        }
        self.enumeration_keys(value).map(|keys| Enumeration::Keys(keys.into_iter()))
    }
    fn enumeration_keys(&mut self, value: Value) -> Result<Vec<Value>, Fault> {
        if let Value::Definition(view) = &value { return Ok(view.keys()); }
        if let Value::WritableField(f) = &value {
            return self.enumeration_keys(Value::StoredField(Arc::new(f.snapshot()?)));
        }
        if let Value::Array(o) | Value::OleArray(o) | Value::Object(o) = &value {shared_graph::refresh(o)?;}
        let numeric_keys = matches!(
            &value,
            Value::Array(_) | Value::Arguments(_) | Value::Paths(_) | Value::StoredField(_)
                | Value::RichField(_) | Value::Database(_) | Value::InetAddr(_)
        ) || matches!(&value, Value::Object(o)
            if o.borrow().contains_key("\0report_collection"));
        let named_slots = matches!(&value, Value::Object(o) if object_slots::tracked(&o.borrow()));
        let reserved = self.catalog_names.names(&value)?;
        let mut keys = match value {
            Value::Null => return Err(Fault::api(7002, "")),
            Value::InetAddr(a) => (0..a.len()).map(|i| i.to_string()).collect(),
            Value::RichField(f) => (0..f.borrow().len()?).map(|i|i.to_string()).collect(),
            Value::StoredField(f) => (0..f.text_object_count()?)
                .map(|i| i.to_string())
                .collect(),
            Value::Database(o) => {
                let scope = Self::db_scope(&o)?;
                self.synchronize_shared_database(scope)?;
                let n = self
                    .dbhost
                    .as_ref()
                    .ok_or("DataBase enumeration host unavailable")?
                    .borrow()
                    .volumes(scope)?
                    .len();
                (0..n).map(|i| i.to_string()).collect()
            }
            Value::Object(o) => {
                let mut keys = Self::keys(&o)?;
                if web_request::directory_type(&o).is_some() {
                    keys.retain(|key| !matches!(key.as_str(), "Base" | "Globals"));
                }
                if let Some((_, _, baseline)) = &self.request_baseline {
                    if matches!(self.scopes[0].borrow().get("this"), Some(Value::Object(connection)) if Rc::ptr_eq(connection, &o))
                    {
                        keys.retain(|k| {
                            self.request_parameters.contains(k)
                                || (!baseline.contains_key(k)
                                    && !matches!(k.as_str(), "Request" | "Globals" | "Server"))
                        });
                    }
                }
                keys
            }
            Value::RegistryKey(_) | Value::RegistryValue(_) => return Err(Fault::api(7010, "Registry objects do not support property enumeration")),
            Value::ReadOnlyObject(o) => {
                let directory = web_request::directory_type(&o).is_some();
                let o = o.borrow();
                o.keys()
                    .filter(|k| {
                        !k.starts_with('\0')
                            && !(directory && matches!(k.as_str(), "Base" | "Globals"))
                            && (!o.contains_key("\0enumerate_numeric")
                                || k.parse::<u16>().is_ok())
                    })
                    .cloned()
                    .collect()
            }
            Value::Function(f) => {
                if f.activation_args.is_some() { return Ok(Vec::new()); }
                let properties = f.properties.borrow();
                let mut keys = properties
                    .keys()
                    .filter(|k| k.as_str() != "prototype" && !k.starts_with('\0'))
                    .cloned()
                    .collect::<Vec<_>>();
                if let Some(Value::Object(prototype)) = properties.get("prototype") {
                    keys.extend(Self::keys(prototype)?);
                }
                keys.sort();
                keys.dedup();
                keys
            }
            Value::Array(o) | Value::Arguments(o) | Value::Paths(o) => {
                let m=o.borrow();
                m.keys().filter(|k| k.as_str()!="length" && !k.starts_with('\0') &&
                    (!m.contains_key("\0enumerate_numeric") || k.parse::<usize>().is_ok())).cloned().collect()
            }
            v if v.document_properties().is_some() => v.document_properties().unwrap()
                .borrow().keys().filter(|k| !document_instance::builtin(k) && !k.starts_with('\0'))
                .cloned().collect(),
            other => {
                return Err(format!("for-in requires an object or array: {:?}", std::mem::discriminant(&other)).into())
            }
        };
        let merge = !reserved.is_empty();
        keys.extend(reserved);
        if named_slots {
            object_slots::sort_names(&mut keys);
        } else {
        keys.sort_by(|a, b| match (a.parse::<usize>(), b.parse::<usize>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
            _ => a.cmp(b),
        });
        }
        if merge { keys.dedup(); }
        Ok(keys.into_iter().map(|key| {
            if numeric_keys {
                key.parse::<usize>().ok().map(|i| Value::integer(i as i64)).unwrap_or(Value::String(key.into()))
            } else { Value::String(key.into()) }
        }).collect())
    }
    fn function(&self, name: Option<String>, params: Vec<String>, body: Arc<Vec<Stmt>>, _anonymous: bool, local_assignments: bool) -> Value {
        let prototype = Value::Object(Rc::new(RefCell::new(HashMap::new())));
        let properties = Rc::new(RefCell::new(HashMap::from([(
            "prototype".into(),
            prototype,
        )])));
        let mut env = vec![self.scopes[0].clone()];
        // The form object is the private namespace of its script. Named
        // declarations must survive calls but never replace URL handlers or
        // the same-named functions of another form rendered in this request.
        if let Some(form) = self.scopes.get(1).filter(|scope|
            scope.borrow().contains_key("\0form_script"))
        {
            env.push(form.clone());
        }
        // A queued Execute supplies a connection whose libraries may be loaded
        // after a function is defined. Retain that receiver, not Execute's
        // temporary variables or the calling function's lexical locals.
        if self.scheduled_request {
            for scope in self.scopes.iter().skip(1) {
                let scope = scope.borrow();
                if scope.contains_key("\0execute_locals") {
                    if let Some(receiver) = scope.get("this") {
                        env.push(Rc::new(RefCell::new(HashMap::from([
                            ("this".into(), receiver.clone()),
                        ]))));
                    }
                }
            }
        }
        {
            let mut cells = self.closure_cells.borrow_mut();
            cells.extend(env.iter().map(Rc::downgrade));
            cells.push(Rc::downgrade(&properties));
            if let Some(Value::Object(p)) = properties.borrow().get("prototype") {
                cells.push(Rc::downgrade(p));
            }
        }
        Value::Function(Rc::new(Function {
            params: Rc::new(params),
            body,
            env: Rc::new(env),
            name,
            properties,
            local_assignments,
            activation_args: None,
        }))
    }
    fn property(o: &Object, key: &str) -> Result<Option<Value>, Fault> {
        if key.as_bytes().first().is_some_and(u8::is_ascii_digit) && o.borrow().contains_key("\0empty_rows") {
            report_document::ensure_row(o,key)?;
        }
        // Most KS structures contain the requested field themselves. Do not
        // allocate a cycle-detection set for every field read in a row loop.
        // Refresh shared objects before checking even this direct path.
        shared_graph::refresh(o)?;
        let mut current = {
            let m = o.borrow();
            if let Some(v) = m.get(key) {
                return Ok(Some(v.clone()));
            }
            if key == "constructor" {
                if let Some(v) = m.get("\0constructor") {
                    return Ok(Some(v.clone()));
                }
            }
            match m.get("\0prototype") {
                Some(Value::Object(p)) => Some(p.clone()),
                _ => return Ok(None),
            }
        };
        let mut seen = [0usize; 64];
        seen[0] = Rc::as_ptr(o) as usize;
        let mut depth = 1;
        while let Some(o) = current {
            let identity = Rc::as_ptr(&o) as usize;
            if depth == seen.len() || seen[..depth].contains(&identity) {
                return Err("prototype chain cycle/depth limit".into());
            }
            seen[depth] = identity;
            depth += 1;
            shared_graph::refresh(&o)?;
            let m = o.borrow();
            if let Some(v) = m.get(key) {
                return Ok(Some(v.clone()));
            }
            if key == "constructor" {
                if let Some(v) = m.get("\0constructor") {
                    return Ok(Some(v.clone()));
                }
            }
            current = match m.get("\0prototype") {
                Some(Value::Object(p)) => Some(p.clone()),
                _ => None,
            };
        }
        Ok(None)
    }
    fn keys(o: &Object) -> Result<Vec<String>, Fault> {
        let mut keys = std::collections::HashSet::new();
        let mut seen = std::collections::HashSet::new();
        let mut current = Some(o.clone());
        while let Some(o) = current {
            if seen.len() >= 64 || !seen.insert(Rc::as_ptr(&o) as usize) {
                return Err("prototype chain cycle/depth limit".into());
            }
            shared_graph::refresh(&o)?;
            let m = o.borrow();
            keys.extend(m.keys().filter(|k| !k.starts_with('\0') &&
                (!m.contains_key("\0enumerate_numeric") || k.parse::<usize>().is_ok())).cloned());
            current = match m.get("\0prototype") {
                Some(Value::Object(p)) => Some(p.clone()),
                _ => None,
            };
        }
        Ok(keys.into_iter().collect())
    }
    fn invalid_array_delete(base: &Value, key: &Value) -> bool {
        if !matches!(base, Value::Array(_)) { return false; }
        match key {
            Value::Bool(_) => true,
            Value::Scalar(s) => !matches!(**s, boxed_scalar::Scalar::Number(_)),
            Value::String(s) => {
                let s = s.borrow();
                !s.is_empty() && !s.chars().next().unwrap().is_alphabetic()
                    && !s.bytes().all(|b| b.is_ascii_digit())
            }
            Value::Number(Number::Real(n)) => !n.is_finite() || n.fract() != 0.0,
            _ => false,
        }
    }
    fn property_key(base: &Value, key: Value) -> String {
        let key = match key {
            Value::Scalar(ref n) if matches!(**n, boxed_scalar::Scalar::Number(_)) =>
                Value::Number(n.integer().expect("Number conversion")),
            v => v,
        };
        if let Value::Arguments(object) = base {
            if let Value::Number(Number::Integer(index)) = key {
                return if index == 2001 { "length".into() } else { index.to_string() };
            }
            let name = key.text();
            if name == "length" { return name; }
            // Unlike Array, Arguments interns named properties as appended
            // slots, including a missing named read. Integer indices bypass
            // this name table; real and string indices are property names.
            let name = format!("\0argument:{name}");
            let mut map = object.borrow_mut();
            if let Some(index) = map.get(&name) { return index.text(); }
            let index = map["length"].number().unwrap() as u32;
            map.insert(name, Value::integer(index as i64));
            map.insert("length".into(), Value::integer(index as i64 + 1));
            return index.to_string();
        }
        if let (Value::Definition(_), Value::Number(Number::Integer(index))) = (base, &key) {
            return (*index as u16).to_string();
        }
        // String's integer property slot 1 is length; real, Boolean and
        // string keys keep their distinct native property lookup semantics.
        if matches!(base, Value::String(_)) && matches!(&key,
            Value::Number(Number::Integer(1))) {
            return "length".into();
        }
        let key = key.text();
        // Native Array treats an empty/undefined subscript as index zero and
        // accepts leading zeroes in decimal indices. Keep nonnumeric names
        // for method dispatch; do not trim or parse fractions/hex as indices.
        if matches!(base, Value::Array(_) | Value::OleArray(_)) {
            if key.is_empty() {
                return "0".into();
            }
            if key.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(index) = key.parse::<u32>() {
                    return index.to_string();
                }
            }
        }
        key
    }
    fn member(&self, base: Value, key: String) -> Result<Value, Fault> {
        if let Value::Regex(pattern) = &base {
            if self.office.is_some() { return pattern.member(&key); }
        }
        if let Value::Paths(paths) = &base { return self.path_at(paths, &key); }
        if key == "valueOf" && (web_request::host_object(&base)
            || matches!(&base, Value::Decimal(_))
            || matches!(&base, Value::Host(super::host::Handle::Rows(_)))
            || matches!(&base, Value::ReadStream(s) if s.borrow().sql.is_some())
            || matches!(&base, Value::Native(n) if n=="Shell")
            || matches!(&base, Value::ReadOnlyObject(o) if shell_host::kind(o).is_some())) { return Ok(base); }
        if let Value::Array(o) | Value::OleArray(o) | Value::Object(o) | Value::ReadOnlyObject(o) | Value::Document(_, _, o) = &base { shared_graph::refresh(o)?; }
        if matches!(&base, Value::File(_) | Value::LogFile(_)) &&
            matches!(key.as_str(), "constructor" | "prototype") {
            return Ok(Value::Null);
        }
        if let Some(value) = self.classes.member(&base, &key)? { return Ok(value); }
        if let Value::Mail(handle) = &base {
            return if key == "valueOf" { Ok(base) } else { handle.get(&key) };
        }
        match &base {
            Value::Database(o) => self.synchronize_shared_database(Self::db_scope(o)?)?,
            Value::Volume(scope, _) => self.synchronize_shared_database(*scope)?,
            _ => {},
        }
        if let Value::Function(f) = &base { shared_graph::refresh(&f.properties)?; }
        if let Value::ReadStream(s)=&base {shared_graph::refresh(&s.properties)?;}
        if let Some(properties) = base.document_properties() { shared_graph::refresh(&properties)?; }
        if base.document_properties().is_some() {
            match key.as_str() {
                "Fields" => return Ok(document_view::view(&base)),
                "UpdateFlag" => return Ok(Value::Bool(document_view::update_flag(&base)?)),
                _ if document_instance::method(&key) => return Ok(Value::Null),
                _ => {}
            }
        }
        if let Value::ReadOnlyObject(o) = &base {
            if let Some(owner) = document_view::owner(o) {return self.fields_get(owner, &key);}
        }
        if key == "GetFontAttrArray" && matches!(&base, Value::Object(o)|Value::ReadOnlyObject(o)
            if matches!(o.borrow().get(&key),Some(Value::Native(v)) if v == "report.text.fonts")) {
            return Ok(Value::Null);
        }
        if let Value::Document(_, _, props) = &base {
            let draft = props.borrow().get("\0read_draft").cloned();
            if let Some(Value::EditDocument(d)) = draft { return self.edit_property(d, key); }
        }
        if let Value::OleArray(array) = &base { return Ok(ole_array::member(array, &key)); }
        if let Value::HashedData(object) = &base {
            return hashed_data::member(object, &key);
        }
        if let Value::Xml(object) = &base {
            return xml_ole::member(object, &key);
        }
        if let Value::Object(o) = &base {
            if key == "toString" && o.borrow().contains_key("\0packing") {
                return packing_vars::serialize(&o.borrow()).map(|s| Value::String(s.into()));
            }
            if let Some(target) = packing_vars::target(&base, &key)? {
                return self.member(Value::Object(target),key);
            }
        }
        if let Value::Object(o) = &base {
            if let Some(Value::String(kind))=o.borrow().get("\0report_collection") {
                let kind = kind.borrow();
                if (matches!(kind.as_str(),"rows"|"cells") && matches!(key.as_str(),"Add"|"Remove")) ||
                    (kind.as_str()=="parts" && matches!(key.as_str(),"InsertText"|"InsertTable"|"Insert"|"TextLength")) {
                    return Ok(Value::Native(format!("report.collection.{key}")));
                }
            }
        }
        match (base, key.as_str()) {
            (Value::Native(n), _) if n == "method.unbound" => Err(Fault::api(7010, "")),
            (Value::Scalar(_), _) => Ok(Value::Null),
            (Value::Native(n), _) if n == "String" && key.parse::<i64>().is_ok() => Ok(Value::Null),
            (Value::Native(n), "styles") if n=="KodeksFormatRTFWriter" => {
                Ok(self.rtf_styles.borrow_mut().get_or_insert_with(report_rtf::styles).clone())
            }
            (Value::Native(n), "ReadFromStream" | "ReadFromRTF") if n == "Document" => Ok(Value::Null),
            (Value::EditDocument(d), _) => self.edit_property(d, key),
            (Value::WritableField(f), _) => self.writable_property(f, key),
            (
                Value::Document(oid, scope, props),
                "Lock" | "Unlock" | "Write" | "NewField" | "DeleteField" | "Delete" | "SaveTo",
            ) => Ok(Value::DocumentMethod(oid, scope, key, props)),
            (Value::ScriptException(text), "errText") => Ok(Value::String(text.into())),
            (Value::ScriptException(_), "Code") => Ok(Value::numeric(668.0)),
            (Value::ScriptException(_), _) => Ok(Value::Null),
            (Value::ApiException(_, text), "errText") => Ok(Value::String(text.into())),
            (Value::ApiException(code, _), "Code") => Ok(Value::numeric(code as f64)),
            (Value::ApiException(_, _), _) => Ok(Value::Null),
            (Value::Native(n), "parse" | "UTC") if n == "Date" =>
                Ok(Value::DateMethod(super::date::Date::from_millis(0.0).handle(), key)),
            (Value::Native(n), "stringify" | "parse") if n == "KJSON" => {
                Ok(Value::Native(format!("KJSON.{key}")))
            }
            (Value::Native(n), "KeyboardLayouts") if n=="Shell"=>Ok(shell_host::layouts()),
            (Value::Native(n), "Execute" | "ExecuteStart" | "CanExecute" | "MachineName" | "UserLogin") if n=="Shell"=>
                Ok(Value::Native("method.unbound".into())),
            (Value::Native(n), _) if n=="Shell"=>Ok(Value::Null),
            (Value::Native(n), _) if n == "Math" => Ok(math::property(&key)),
            (Value::StoredField(f), _) if f.data().wire_type == 4 && key.parse::<usize>().is_ok() =>
                f.text_object(key.parse::<usize>().unwrap()),
            (Value::RichField(text), "Attr") => Ok(Value::integer(text.borrow().attr as i64)),
            (Value::RichField(_), "Type") => Ok(Value::integer(4)),
            (Value::RichField(_), "length") => Ok(Value::Null),
            (Value::RichField(text), _) if key.parse::<usize>().is_ok() => Ok(text.borrow().at(key.parse::<usize>().unwrap())?.map(Value::Object).unwrap_or(Value::Null)),
            (Value::RichField(_), _) => Ok(Value::Null),
            (Value::FormTab(tab), "isEmpty") => Ok(Value::FormTabMethod(tab)),
            (Value::FormTab(tab), _) => Ok(match key.as_str() {
                "name" => Value::String(tab.name.clone().into()),
                "attr" => Value::numeric(tab.attr as f64),
                "type" => Value::numeric(match tab.kind.as_str() { "text" => 1.0, "autotext" => 2.0, _ => 16.0 }),
                "fullText" => Value::Bool(false),
                _ => Value::Null,
            }),
            (Value::List(_), key) if record_list::method(key) => Ok(Value::Null),
            (Value::List(list), "Size") => {
                Ok(Value::numeric(self.list_len(&list.borrow())? as f64))
            }
            (Value::List(list), "Area") => Ok(Value::numeric(list.borrow().area as f64)),
            // In K5 a boolean write reverses a sorted List, but the getter
            // remains false even when NumDocByOrder enumerates it backwards.
            (Value::List(_), "isReverse") => Ok(Value::Bool(false)),
            (Value::List(list), "Base") => {
                // Every read returns a distinct handle for the same scope.
                let scope = list.borrow().scope;
                let Value::Database(db) = self.database_for(scope)? else { unreachable!() };
                let fields = db.borrow().clone();
                Ok(Value::Database(Rc::new(RefCell::new(fields))))
            }
            (Value::List(list), "Context") => Ok(list.borrow().context()
                .map(|s| Value::String(s.to_owned().into())).unwrap_or(Value::Null)),
            (Value::List(list), "fuzzySearch") => Ok(Value::Bool(list.borrow().weighted())),
            (Value::List(list), "Error" | "ErrorPos" | "ErrorSize") => {
                let i = match key.as_str() { "Error" => 0, "ErrorPos" => 1, _ => 2 };
                Ok(Value::integer(list.borrow().condition_error[i] as i64))
            }
            (Value::List(list), "Order") if list.borrow().weighted() => Ok(Value::integer(32767)),
            (Value::List(list), "Order") => Ok(match list.borrow().order.as_deref() {
                Some([field]) => Value::numeric(*field as f64),
                Some(fields) if !fields.is_empty() => array(fields.iter().map(|n| Value::numeric(*n as f64))),
                _ => Value::numeric(0.0),
            }),
            (Value::List(list), _) => {
                let l = list.borrow();
                let Ok(index) = key.parse::<usize>() else {return Ok(Value::Null);};
                Ok(self
                    .list_item(&l, index)?
                    .map(|id| self.document(id, l.scope))
                    .unwrap_or(Value::Null))
            }
            (Value::Css(css), "cssRules") => Ok(Value::CssRules(Arc::new(()),css)),
            (Value::Css(_), "insertRule" | "deleteRule") => Ok(Value::Null),
            (Value::CssRules(_,css), "length") => Ok(Value::numeric(css.borrow().len() as f64)),
            (Value::CssRules(_, _), "item") => Ok(Value::Null),
            (Value::CssRules(_, _), _) if key.parse::<usize>().is_ok() => Err(Fault::api(7010,"")),
            (Value::Css(_)|Value::CssRules(_, _), _) => Ok(Value::Null),
            (Value::Native(n), "MAX_value") if n == "Number" => Ok(Value::numeric(1.7e308)),
            (Value::Native(n), "MIN_value") if n == "Number" => Ok(Value::numeric(1.7e-308)),
            (Value::Native(n), _) if matches!(n.as_str(), "String" | "Number" | "Boolean" | "Array") => Ok(Value::Null),
            (Value::Signal(_), _) => Ok(Value::Null),
            (Value::Mutex(m), "Lock" | "TryLock" | "UnLock") => Ok(Value::MutexMethod(m, key)),
            (Value::RegistryKey(handle), "Name") => Ok(Value::String(
                self.registry.as_ref().ok_or("Registry unavailable")?
                    .key(handle.require_id()?)?.name.clone().into())),
            (Value::RegistryKey(handle), "Key") => Ok(Value::integer(handle.require_id()? as i64)),
            (Value::RegistryKey(handle), "UpKeyName") => Ok(Value::String(handle.up_name.clone().into())),
            (Value::RegistryKey(handle), "OpenKey" | "CreateKey" | "EnumKey" | "EnumValue"
                | "QueryValue" | "SetValue" | "DeleteValue" | "DeleteKey") =>
                Ok(Value::RegistryMethod(handle.require_id()?, key)),
            (Value::RegistryKey(_), _) => Ok(Value::Null),
            (Value::RegistryValue(entry), _) => registry_host::member(&entry, &key),
            (Value::Null, _) => Err(Fault::api(7010, "")),
            (Value::StoredField(f), "Attr") => Ok(Value::numeric(f.data().id as f64)),
            (Value::StoredField(f), "Type") => Ok(Value::numeric(f.data().wire_type as f64)),
            (Value::StoredField(f), "Value") if matches!(f.data().wire_type,8|14) => Ok(Value::Null),
            (Value::StoredField(f), "Value") => f.value(),
            (Value::StoredField(f), "NumDoc") if f.data().wire_type == 5 => f.value(),
            (Value::StoredField(f), "Stream") if matches!(f.data().wire_type, 8 | 14) => f.value(),
            (Value::StoredField(f), "FileName" | "FileDate" | "CharSet" | "Mime") if matches!(f.data().wire_type, 8 | 14) => document_fields::binary_property(f.data(),&key),
            (Value::StoredField(f), "Link") if f.data().wire_type == 5 => f.value(),
            (Value::StoredField(_), _) => Ok(Value::Null),
            (Value::ReadStream(stream), _) => {
                let s = stream.borrow();
                if s.closed {
                    return Err("stream closed".into());
                }
                match key.as_str() {
                    "length" => Ok(Value::numeric((s.data.len() + s.encoded_extra) as f64)),
                    "position" if s.virtual_text || s.native_memory || s.sql.is_some() => Ok(Value::integer(s.position as i64)),
                    "textMode" if s.virtual_text || s.sql.is_some() => Ok(stream.properties.borrow().get("textMode").cloned().unwrap_or(Value::Bool(false))),
                    "CharSet" if s.virtual_text || s.sql.is_some() => Ok(stream.properties.borrow().get("CharSet").filter(|v| !matches!(v,Value::Null)).cloned().unwrap_or_else(|| Value::String("".into()))),
                    "ModifyTime" | "FileName" if s.sql.is_some() => s.sql.as_ref().unwrap().property(&key),
                    _ if s.sql.is_some() && sql_stream::method(&key) => Ok(Value::Native("method.unbound".into())),
                    "CharSet" if s.native_memory => Ok(stream.properties.borrow().get("CharSet").filter(|v| !matches!(v, Value::Null)).cloned().unwrap_or_else(|| Value::String("".into()))),
                    "CharSet" => Ok(Value::String(s.charset.clone().into())),
                    "escapeStr" => Ok(stream.properties.borrow().get("escapeStr").cloned().unwrap_or(Value::Null)),
                    "Escape" => Ok(stream.properties.borrow().get("Escape").cloned().unwrap_or(Value::Null)),
                    _ if s.sql.is_some() => Ok(stream.properties.borrow().get(&key).cloned().unwrap_or(Value::Null)),
                    "read" | "readByte" | "readLine" | "reset" | "close" | "copyTo" | "Print"
                    | "PrintS" | "write" | "writeByte" | "skip" => {
                        if key == "close" && (s.virtual_text || s.native_memory) {
                            return Ok(Value::Null);
                        }
                        // A property reference has no stream receiver. Calling
                        // it is distinct from invoking the method on a stream.
                        Ok(Value::Native("method.unbound".into()))
                    }
                    _ => Ok(Value::Null),
                }
            }
            (
                Value::HttpOutput,
                "read" | "readByte" | "readLine" | "reset" | "copyTo" | "length",
            ) => self.member(self.http_input.clone(), key),
            (
                Value::HttpOutput,
                "Print" | "PrintS" | "write" | "StopBuffMode",
            ) => Ok(Value::Native(format!("stream.{key}"))),
            (Value::HttpOutput, _) => Ok(self
                .http_output
                .borrow()
                .get(&key)
                .cloned()
                .unwrap_or(Value::Null)),
            (Value::LogFile(_), "ReadOnly") => Ok(Value::Bool(false)),
            (Value::LogFile(_), _) => Ok(Value::Null),
            (Value::Document(_, scope, _), "Base") => self.document_base(scope),
            (Value::Document(oid, scope, _), "Volume") => Ok(Value::Volume(
                scope,
                self.dbhost
                    .as_ref()
                    .ok_or("Document.Volume requires database context")?
                    .borrow()
                    .document_volume(scope, oid)?.handle(),
            )),
            (Value::Document(oid, _scope, _), "NumDoc") => Ok(Value::numeric(oid as f64)),
            (Value::Document(oid, scope, props), "Ver") => {
                if let Some(version) = Self::handle_revision(&props) {
                    return Ok(Value::numeric(version as f64));
                }
                if let Some(host) = &self.dbhost {
                    if let Some(version) = host.borrow().document_revision(scope, oid)? {
                        return Ok(Value::numeric(version as f64));
                    }
                }
                // Opaque content revision for this read-only runtime's cache keys.
                use std::hash::{Hash, Hasher};
                let record = self.handle_record(oid, scope, &props)?;
                let mut hash = std::collections::hash_map::DefaultHasher::new();
                format!("{record:?}").hash(&mut hash);
                Ok(Value::String(format!("{:016x}", hash.finish()).into()))
            }
            (Value::Document(oid, scope, props), "Area") => Ok(Value::numeric(
                self.handle_metadata(oid, scope, &props)?.area as f64,
            )),
            (Value::Document(_, _, _), "Locked") => Ok(Value::Bool(false)),
            (Value::Document(oid, scope, props), "AreaName") => {
                let area = self.handle_metadata(oid, scope, &props)?.area;
                let structure = self.member(self.database_for(scope)?, "Struct".into())?;
                let definition = self.member(structure, area.to_string())?;
                self.member(definition, "Name".into())
            }
            (Value::Document(oid, scope, props), "Name") => Ok(self
                .handle_metadata(oid, scope, &props)?
                .name
                .map(|b| Value::String(crate::db::decode(&b).into()))
                .unwrap_or(Value::Null)),
            (Value::DirStat(e), "Name") => Ok(Value::String(e.name.into())),
            (Value::DirStat(e), "lastModified") => Ok(Value::Date(super::date::Date::from_number(e.modified)?.handle())),
            (Value::DirStat(e), "length") => Ok(Value::numeric(e.size as f64)),
            // The native flag reports the underlying file attribute. It is
            // independent of the runtime's narrower authorization to write.
            (Value::File(file), "ReadOnly") => Ok(Value::Bool(std::fs::metadata(&file.path)
                .map_or(true, |meta| meta.permissions().readonly()))),
            (Value::File(_) | Value::DirStat(_), _) => Ok(Value::Null),
            (Value::DirectoryProbe(p), "isDirectory" | "toString") => {
                Ok(Value::FileMethod(p, key))
            }
            (Value::DirectoryProbe(_), _) => Err(format!(
                "File.{key}: directory probe supports only existence and isDirectory checks"
            )
            .into()),
            (Value::InetAddr(a), _) => Ok(a.member(&key)),
            (Value::FilePath(_), _) => Ok(Value::Null),
            (Value::Function(f), _) if f.activation_args.is_some() => Ok(if key == "arguments" {
                Value::Arguments(f.activation_args.as_ref().unwrap().object())
            } else { Value::Null }),
            (Value::Function(f), "prototype") => Ok(Value::Function(f)),
            (Value::Function(f), _) => {
                let properties = f.properties.borrow();
                if let Some(value) = properties.get(&key) {
                    return Ok(value.clone());
                }
                // K5 exposes class methods/metadata through both Ctor and
                // Ctor.prototype. The participant wrappers use both spellings.
                if let Some(Value::Object(prototype)) = properties.get("prototype") {
                    return Ok(Self::property(prototype, &key)?.unwrap_or(Value::Null));
                }
                Ok(Value::Null)
            }
            (Value::TempDocument(d), "NewField" | "Compile" | "Execute" | "Attr" | "Lock" | "Unlock" | "Write" | "Delete" | "TestRead") => {
                Ok(Value::TempMethod(d, key))
            }
            (Value::TempDocument(d), _) => self.temporary_property(d, key),
            (Value::TextField(t), "InsertText") => Ok(Value::FieldMethod(t)),
            (Value::TextStream(t), "Print" | "PrintS") => Ok(Value::StreamMethod(t, key)),
            (Value::RichStream(t), "Print" | "PrintS") => {
                Ok(Value::StreamMethod(t, format!("rich.{key}")))
            }
            (Value::Date(_), _) => Ok(Value::Null),
            (Value::Definition(view), _) => Ok(view.member(&key)),
            (Value::Database(o), _) => {
                let scope = Self::db_scope(&o)?;
                if let Some(host) = &self.dbhost {
                    if key == "Version" {return Ok(Value::integer(host.borrow().database_version(scope)? as i64));}
                    if key == "isVolumsLocked" {
                        return Ok(Value::Bool(self.has_document_locks(scope)));
                    }
                    if key == "Struct" {
                        return Ok(schema_view::View::root(host.borrow().shared_schema(scope)?));
                    }
                    if let Ok(i) = key.parse::<usize>() {
                        return Ok(host
                            .borrow()
                            .volumes(scope)?
                            .get(i)
                            .map(|v| Value::Volume(scope, v.clone().handle()))
                            .unwrap_or(Value::Null));
                    }
                }
                let fields = o.borrow();
                if let ("Struct", Some(Value::Definition(view))) = (key.as_str(), fields.get(&key)) {
                    return Ok(Value::Definition(Arc::new(view.as_ref().clone())));
                }
                Ok(fields.get(&key).cloned().unwrap_or(Value::Null))
            }
            (Value::Volume(scope, handle), _) => {
                let host = self.dbhost.as_ref().ok_or("Volume host not configured")?;
                let v = host
                    .borrow()
                    .volumes(scope)?
                    .into_iter()
                    .find(|v| v.id == handle.id)
                    .ok_or_else(|| Fault::Script(Value::String("Volume is detached".into())))?;
                match key.as_str() {
                    "Struct" => Ok(schema_view::View::root(
                        host.borrow().shared_volume_schema(scope, v.id)?,
                    )),
                    "FileName" => Ok(Value::String(super::path::volume_file_name(&v.name).into())),
                    "toString" => Ok(Value::StringMethod(super::path::volume_file_name(&v.name).into(), key)),
                    "name" => Ok(Value::String(v.title.into())),
                    "updatenum" => Ok(Value::numeric(v.update as f64)),
                    "DataBase" => self.database_for(scope),
                    "id" => Ok(Value::integer(v.serial as i64)),
                    "readOnly" => Ok(Value::Bool(!v.open_for_update)),
                    // A read-only connection is distinct from physical
                    // protection. Neither getter grants a write capability.
                    "noWriteAccess" => Ok(Value::Bool(v.stats.file_read_only)),
                    "forUpdate" => Ok(Value::Bool(!v.stats.file_read_only)),
                    "OpenExclusive" => Ok(Value::Bool(false)),
                    "nUsers" => Ok(Value::integer(1)),
                    "KodeksVersion" => Ok(Value::integer(v.stats.format.into())),
                    "demo" => Ok(Value::Bool(v.stats.demo)),
                    "isSigned" => Ok(Value::Bool(v.stats.signed)),
                    "textIndexMode" => Ok(Value::integer(i64::from(!v.stats.has_words))),
                    "maxdoc" | "needSize" | "Version" => {
                        let live = host.borrow().volume_stats(&v)?;
                        Ok(Value::integer(match key.as_str() {
                            "Version" => live.version.into(),
                            "needSize" => live.size as i64,
                            _ => live.maxdoc.into(),
                        }))
                    }
                    _ => Ok(Value::Null),
                }
            }
            // AppObj case 0x7fff000f wraps
            // the execution context's database (+0x4c), not config.db4.
            // Scope 0 is this catalog runtime's default database.
            (Value::Application(_), "DataBase") => self.document_base(0),
            (Value::Application(_), "OSversion") => Ok(Value::String(format!(
                "{} · {} ({} bit)",
                std::env::consts::OS,
                std::env::consts::ARCH,
                usize::BITS
            ).into())),
            (Value::Application(_), "RuntimeVersion") => Ok(Value::String(crate::product::runtime_version().into())),
            (Value::Application(_), "GetFindObjects") => Ok(Value::Native("GetFindObjects".into())),
            (Value::Application(_), "FindObjects") => Ok(Value::Native("FindObjects".into())),
            (Value::Native(n), "AddObject") if n == "FindObjects" => {
                Ok(Value::Native("FindObjects.AddObject".into()))
            }
            (Value::Application(_), "Servers") => {
                let server = Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
                    (
                        "hostname".into(),
                        Value::String(
                            std::env::var("KODEKS_HOST").unwrap_or_else(|_| "127.0.0.1".into()).into(),
                        ),
                    ),
                    (
                        "port".into(),
                        Value::numeric(
                            crate::listen_config::effective_port(self.registry.as_ref())? as f64,
                        ),
                    ),
                    ("prefix".into(), Value::String(String::new().into())),
                ]))));
                Ok(Value::Array(Rc::new(RefCell::new(HashMap::from([
                    ("0".into(), server),
                    ("length".into(), Value::numeric(1.0)),
                ])))))
            }
            (Value::Application(_), "MIME") => {
                let reg = self.registry.as_ref().ok_or("MIME registry unavailable")?;
                let key = reg
                    .open("SOFTWARE\\Kodeks\\Web\\MIME")?
                    .ok_or("MIME registry key absent")?;
                let entries = reg
                    .key(key)?
                    .values
                    .iter()
                    .map(|entry| {
                        Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
                            ("Pattern".into(), Value::String(entry.name.clone().into())),
                            ("Type".into(), Value::String(entry.value.clone().into())),
                        ]))))
                    })
                    .collect::<Vec<_>>();
                let mut array = entries
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (i.to_string(), v))
                    .collect::<HashMap<_, _>>();
                array.insert("length".into(), Value::numeric(array.len() as f64));
                Ok(Value::Array(Rc::new(RefCell::new(array))))
            }
            (Value::Application(_), "RuntimeListenAddress") => {
                let endpoint = match crate::listen_config::address() {
                    Some(address) => address.to_string(),
                    None => format!("{}:{}", std::env::var("KODEKS_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
                        crate::listen_config::effective_port(self.registry.as_ref())?),
                };
                Ok(Value::String(endpoint.into()))
            }
            (Value::Native(n), "UseWinInet") if n == "InetConnection" => Ok(Value::Bool(false)),
            // Compatibility identity used by mp__ctxGetKsContext.
            // AppObj lacks Toolbar and UserAgent.
            (Value::Application(_), "Name") => Ok(Value::String("KODWEB".into())),
            (Value::Application(app), "Version") => {
                // Startup rewrites RegInfo from these same saved fields. Keep
                // its native compatibility version (x86 or x64), so changing
                // the original executable does not require writing config.db4.
                // User-facing server information uses RuntimeVersion instead.
                if self
                    .config
                    .as_ref()
                    .is_some_and(|config| config.borrow().contains_key("RegInfo"))
                {
                    let metadata = self.member(Value::Application(app), "RegInfo".into())?;
                    if let Value::ReadOnlyObject(fields) = metadata {
                        if let Some(Value::String(version)) = fields.borrow().get("Version") {
                            return Ok(Value::String(version.clone()));
                        }
                    }
                }
                Ok(Value::String("5.3.2.120 (32 bit)".into()))
            }
            (Value::Application(_), "Toolbar" | "UserAgent" | "Protocol") => Ok(Value::Null),
            (Value::Application(_), "GenerateGUID") => Ok(Value::Native("Application.GenerateGUID".into())),
            (Value::Application(_), "RegInfo") => {
                // Compatibility metadata previously saved by the installed original.
                // This does not fabricate a registration key or validate a new license.
                let config = self
                    .config
                    .as_ref()
                    .ok_or("Application configuration unavailable")?;
                let fields = config.borrow();
                let Some(Value::String(json)) = fields.get("RegInfo") else {
                    return Err(
                        "Application.RegInfo: original registration metadata missing".into(),
                    );
                };
                if json.borrow().len() > 16384 {
                    return Err("registration metadata size limit".into());
                }
                let ast = parser::parse(&format!("({json});"))
                    .map_err(|e| format!("registration metadata syntax: {e}"))?;
                let [Stmt::Expression(Expr::Object(items))] = ast.as_slice() else {
                    return Err("registration metadata must be an object".into());
                };
                let mut object = HashMap::new();
                for (name, expr) in items {
                    let value = match expr {
                        Expr::String(s) => Value::String(s.clone().into()),
                        Expr::Number(n) => Value::Number(*n),
                        Expr::Name(s) if s == "null" => Value::Null,
                        Expr::Name(s) if s == "true" || s == "false" => Value::Bool(s == "true"),
                        _ => {
                            return Err(
                                "registration metadata contains a non-scalar expression".into()
                            )
                        }
                    };
                    object.insert(name.clone(), value);
                }
                for key in [
                    "Dealer",
                    "Master",
                    "Network",
                    "Protect",
                    "RegNumber",
                    "UserName",
                ] {
                    if !object.contains_key(key) {
                        return Err(format!("registration metadata field {key} missing").into());
                    }
                }
                object.insert(
                    "GetAttribute".into(),
                    Value::Native("RegInfo.GetAttribute".into()),
                );
                Ok(Value::ReadOnlyObject(Rc::new(RefCell::new(object))))
            }
            (Value::Application(_), "Config") => Ok(Value::ReadOnlyObject(
                self.config
                    .clone()
                    .ok_or("Application configuration unavailable")?,
            )),
            (Value::Application(o), _) => Ok(o.borrow().get(&key).cloned().unwrap_or(Value::Null)),
            (Value::Host(super::host::Handle::Rows(rows)), "_Area") => Ok(rows
                .borrow()
                .area
                .map(|n| Value::numeric(n as f64))
                .unwrap_or(Value::Null)),
            (Value::Host(h @ super::host::Handle::Rows(_)), "FreeTextStatistic") => {
                if let Some(value) = self.sql_properties.get(&h, &key)? { return Ok(value); }
                let super::host::Handle::Rows(rows) = h else { unreachable!() };
                let rows = rows.borrow();
                if rows.fulltext.statistics.is_empty() {
                    return Ok(Value::Null);
                }
                let mut values = HashMap::new();
                for (i, (word, count)) in rows.fulltext.statistics.iter().enumerate() {
                    values.insert(
                        i.to_string(),
                        Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
                            ("Word".into(), Value::String(word.clone().into())),
                            ("Number".into(), Value::numeric(*count as f64)),
                        ])))),
                    );
                }
                values.insert(
                    "length".into(),
                    Value::numeric(rows.fulltext.statistics.len() as f64),
                );
                Ok(Value::Array(Rc::new(RefCell::new(values))))
            }
            (Value::Host(super::host::Handle::Rows(rows)), "isBeforeFirst") =>
                Ok(Value::Bool(rows.borrow().before_first())),
            (Value::Host(super::host::Handle::Rows(rows)), "isAfterLast") =>
                Ok(Value::Bool(rows.borrow().after_last()?)),
            (Value::Host(h @ super::host::Handle::Rows(_)), _) if !super::host::row_method(&key) =>
                Ok(self.sql_properties.get(&h, &key)?.unwrap_or(Value::Null)),
            (Value::Host(h @ super::host::Handle::Rows(_)), _) => Ok(Value::HostMethod(h, key)),
            // Connection and statement methods are only resolved for calls.
            (Value::Host(_), _) => Ok(Value::Null),
            (Value::Array(o) | Value::Arguments(o), _) => Ok(o.borrow().get(&key).cloned().unwrap_or(Value::Null)),
            (Value::Native(n), "GenerateGUID") if n == "Application" => Ok(Value::Native("Application.GenerateGUID".into())),
            (Value::Native(n), "Config") if n == "Application" => Ok(Value::ReadOnlyObject(
                self.config
                    .clone()
                    .ok_or("Application configuration unavailable")?,
            )),
            (Value::Native(n), _) if n == "Application" => Ok(Value::Null),
            (Value::ReadOnlyObject(o), _) => {
                if o.borrow().contains_key("\0globals") {
                    return Ok(self.global_property(&o, &key)?.unwrap_or(Value::Null));
                }
                if record_list::is_condition(&o) {
                    return Ok(record_list::condition_member(&o, &key));
                }
                if key == "Base" {
                    if let Some(base) = self.path_base(&o)? {
                        return Ok(base);
                    }
                }
                if key == "valueOf" && o.borrow().get("\0typename").is_some_and(|v| v.text()=="PictureObject") {
                    return Ok(Value::ReadOnlyObject(o));
                }
                match o.borrow().get(&key).cloned().unwrap_or(Value::Null) {
                    v @ Value::ReadOnlyObject(_) if key == "Image" => Ok(picture::handle(&v)),
                    Value::ReadStream(stream)
                        if key == "Text" && o.borrow().contains_key("\0fonts") =>
                    {
                        // Native TextObject.Text opens a new reader. A probe such
                        // as checkEmptyRow must not consume a later header render.
                        let source = stream.borrow();
                        let value = InputStream::value(&source.data);
                        if let Value::ReadStream(copy) = &value {
                            copy.borrow_mut().encoded_extra = source.encoded_extra;
                            copy.properties.borrow_mut().insert("\0text_stream".into(),Value::Bool(true));
                        }
                        Ok(value)
                    }
                    Value::Unavailable(e) => Err(e.into()),
                    v => Ok(v),
                }
            }
            (Value::Object(o), _) => {
                if matches!(key.as_str(),"parentNode"|"previousSibling"|"nextSibling"|"valueOf"|"nodeValue"|"Image"|"value") {
                    if let Some(v)=format_dom::node_member(&o,&key) { return Ok(v); }
                }
                if key == "Text" && o.borrow().get("\0text_object").is_some_and(Value::truth) {
                    if let Some(Value::ReadStream(stream)) = o.borrow().get(&key) {
                        // Every Text getter opens an independent cursor over the
                        // same bytes. Reading a cell must not consume its render.
                        return Ok(stream.text_view());
                    }
                }
                if key == "prototype" {
                    if let Some(value) = o.borrow().get("\0constructor").cloned() { return Ok(value); }
                }
                // Plain native Object reserves these class/method properties,
                // including on KJSON results and after attempted assignments.
                // User-defined instances retain their explicit prototype chain.
                if matches!(key.as_str(), "constructor" | "prototype" | "valueOf") {
                    let fields = o.borrow();
                    if key == "valueOf" && fields.contains_key("\0constructor")
                        && !fields.contains_key("valueOf") {
                        return Ok(Value::Object(o.clone()));
                    }
                    if !fields.contains_key("\0constructor") && !fields.contains_key("\0prototype")
                        && !fields.contains_key("\0typename") && !fields.contains_key("\0packing") {
                        return Ok(if key == "valueOf" {
                            Value::Object(o.clone())
                        } else {
                            Value::Native("Object".into())
                        });
                    }
                }
                if let Some(value) = Self::property(&o, &key)? {
                    return Ok(format_dom::view(&o,&key,value));
                }
                if object_slots::tracked(&o.borrow()) || o.borrow().contains_key("\0json") || o.borrow().contains_key("\0packing") {
                    return Ok(Value::Null);
                }
                if o.borrow().len() >= 10000 {
                    return Err("KS object member limit".into());
                }
                // Literal lookup does not reserve a connection property.
                // Computed references are resolved earlier by indexed_key.
                Ok(Value::Null)
            }
            (Value::Document(oid, scope, props), "Execute" | "Attr" | "Next" | "TextLength") => {
                Ok(Value::DocumentMethod(oid, scope, key, props))
            }
            (Value::Document(_, _, props), _) => Ok(props
                .borrow()
                .get(&key)
                .cloned()
                .unwrap_or(Value::Null)),
            (Value::Native(n), "Print" | "PrintS") if n == "stream" => {
                Ok(Value::Native(format!("stream.{key}")))
            }
            (Value::Decimal(d), "toString" | "toFormattedString") => {
                Ok(Value::DecimalMethod(d, key))
            }
            (Value::String(s), "length") => Ok(Value::numeric(s.borrow().chars().count() as f64)),
            (v @ (Value::Number(_) | Value::Bool(_)), "toString") => {
                Ok(Value::StringMethod(v.text().into(), key))
            }
            (Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Decimal(_), _) => Ok(Value::Null),
            (value, _) => Err(format!(
                "unsupported KS member {key} on {:?}",
                std::mem::discriminant(&value)
            )
            .into()),
        }
    }
    fn delete_member(&mut self, base: Value, key: String) -> Result<Value, Fault> {
        // Deletion is a no-op on JDBC handles. A SQL stream can drop its
        // own extension fields without mutating the underlying document.
        if matches!(&base, Value::Host(_)) { return Ok(Value::Null); }
        if let Value::ReadStream(s) = &base {
            if s.borrow().sql.is_some() {
                if !sql_stream::builtin(&key) && !key.contains('\0') {
                    let mutation = shared_graph::Mutation::begin(Some(&s.properties), Some(&key))?;
                    s.properties.borrow_mut().remove(&key);
                    return mutation.finish(Ok(Value::Null));
                }
                return Ok(Value::Null);
            }
        }
        if matches!(base, Value::Mail(_)) { return Ok(Value::Null); }
        if class::is_meta(&base) { return Err(Fault::api(7010, "")); }
        if packing_vars::target(&base, &key)?.is_some() { return Ok(Value::Null); }
        // Deleting an instance property resolved through Class is a no-op;
        // it must not erase either the Class field or a shadowed own field.
        if let Some(target) = self.classes.target(&base, &key)? {
            if matches!(&base, Value::Native(n) if n == "Object") {
                return self.delete_member(target, key);
            }
            return Ok(Value::Null);
        }
        let class = class::name(&base).is_some();
        let properties = base.document_properties();
        let tracked = match &base { Value::Object(o) | Value::Array(o) | Value::OleArray(o) | Value::Document(_, _, o) => Some(o), Value::Function(f)=>Some(&f.properties), _ => properties.as_ref() };
        let mutation = shared_graph::Mutation::begin(tracked, Some(&key))?;
        match base {
            Value::OleArray(array) => {
                ole_array::delete(&array, &key);
                return mutation.finish(Ok(Value::Null));
            }
            Value::Arguments(_) => return Ok(Value::Null),
            Value::Array(o) => {
                self.numeric_arrays.invalidate(&o);
                if let Ok(index) = key.parse::<usize>() {
                    let mut map = o.borrow_mut();
                    let length = map.get("length").unwrap().number()? as usize;
                    if index < length {
                        let shifted = map.iter().filter_map(|(k, v)| {
                            k.parse::<usize>().ok().filter(|&i| i > index)
                                .map(|i| ((i - 1).to_string(), v.clone()))
                        }).collect::<Vec<_>>();
                        map.retain(|k, _| k.parse::<usize>().map_or(true, |i| i < index));
                        map.extend(shifted);
                        map.insert("length".into(), Value::integer((length - 1) as i64));
                    }
                }
            }
            Value::Object(o) => {
                self.numeric_arrays.invalidate(&o);
                object_slots::remove(&mut o.borrow_mut(), &key);
            }
            Value::Function(f) => {
                if f.activation_args.is_some() { return Ok(Value::Null); }
                if key != "prototype" {
                    if let Some(Value::Object(prototype)) =
                        f.properties.borrow().get("prototype")
                    {
                        let change=shared_graph::Mutation::begin(Some(prototype),Some(&key))?;
                        prototype.borrow_mut().remove(&key);
                        change.finish(Ok(()))?;
                    }
                }
                f.properties.borrow_mut().remove(&key);
            }
            v if v.document_properties().is_some() => {
                if !document_instance::builtin(&key) { v.document_properties().unwrap().borrow_mut().remove(&key); }
                return mutation.finish(Ok(Value::Null));
            }
            _ => return Err("delete requires a writable object".into()),
        }
        let result = mutation.finish(Ok(Value::Null));
        if class { self.classes.changed(); }
        result
    }
    // Functions assigned by a script to these wrappers keep the current KS
    // receiver. Built-in host methods still receive the wrapper itself.
    fn implicit_receiver(base: &Value) -> bool {
        matches!(base, Value::Array(_) | Value::Document(..) | Value::EditDocument(_)
            | Value::TempDocument(_) | Value::Host(super::host::Handle::Rows(_)))
    }
    fn invalid_call_value(value: &Value) -> bool {
        matches!(value, Value::Null | Value::Number(_) | Value::Bool(_) | Value::String(_)
            | Value::Object(_) | Value::Array(_) | Value::Decimal(_) | Value::Scalar(_))
    }
    fn invoked_member(&self, base: &Value, key: &str, indexed: bool) -> Result<Value, Fault> {
        if let Value::Host(h) = base {
            if matches!(h, super::host::Handle::Rows(_)) {
                if !h.has_method(key) && key != "toString" {
                    if sql_properties::row_builtin(key) {
                        return Err(Fault::api(7010, ""));
                    }
                    if let Some(method) = self.classes.member(base, key)? {
                        return sql_properties::callable(Some(method));
                    }
                    let value = self.sql_properties.get(h, key)?;
                    return sql_properties::callable(value);
                }
            } else if indexed && !h.has_method(key) {
                return Err(Fault::api(7021, ""));
            }
        }
        // Calling a missing name differs from calling an existing slot whose
        // value is undefined. Numeric subscripting selects a slot directly.
        let value = self.member_for_call(base.clone(), key.to_owned())?;
        if matches!(&value, Value::Null) && !indexed && !class::object_member(key) {
            let absent = match base {
                Value::Object(o) if class::name(base).is_none() =>
                    Self::property(o, key)?.is_none(),
                Value::Array(a) => !a.borrow().contains_key(key),
                Value::Decimal(_) => true,
                _ => false,
            };
            if absent {
                return Err(Fault::missing_method());
            }
        }
        Ok(value)
    }
    fn member_for_call(&self, base: Value, key: String) -> Result<Value, Fault> {
        if let Value::ReadOnlyObject(o)=&base {
            if let Some(method)=picture::method(o,&key) {return Ok(method);}
        }
        // Native dispatch resolves a call separately from a property read.
        if key == "valueOf" && (web_request::host_object(&base) || matches!(base, Value::Decimal(_))) {
            return Err(Fault::api(7010, ""));
        }
        if key == "SaveState" {
            if let Value::Object(o) | Value::ReadOnlyObject(o) = &base {
                if web_request::directory_type(o).is_some() && !o.borrow().contains_key(&key) {
                    return Ok(Value::Native("path.SaveState".into()));
                }
            }
        }
        if key == "At" {
            if let Value::Object(o) = &base {
                if web_request::directory_type(o).is_some() && !o.borrow().contains_key("At") {
                    return Ok(Value::Native("At".into()));
                }
                if matches!(self.member(base.clone(), key.clone())?, Value::Null) {
                    return Err(Fault::api(7010, "Object doesn't have '' method"));
                }
            }
            if let Value::ReadOnlyObject(o) = &base {
                if self.settings_edit.is_some() && self.settings_paths().iter().any(|p| Rc::ptr_eq(p,o)) {
                    return Ok(Value::Native("settings.At".into()));
                }
            }
        }
        if matches!(&base, Value::Mail(h) if h.contains(&key)) { return Ok(Value::Null); }
        if matches!(&base, Value::Native(n) if n == "Document")
            && matches!(key.as_str(), "ReadFromStream" | "ReadFromRTF") {
            return Ok(Value::Native(format!("Document.{key}")));
        }
        if let Value::WritableField(_) = &base {
            if key == "InsertText" {return Ok(Value::Native("field.InsertText".into()));}
            if key == "FromStream" {return Ok(Value::Native("field.FromStream".into()));}
        }
        if matches!(key.as_str(),"TextLength"|"ToStream"|"MarkContext") {
            let field = match &base {
                Value::StoredField(f) => Some(f.clone()),
                Value::WritableField(f) => Some(Arc::new(f.snapshot()?)),
                _ => None,
            };
            if let Some(field) = field {
                if field.data().wire_type != 4 {return Err(Fault::api(7010, ""));}
                return Ok(Value::StoredFieldMethod(field, key));
            }
        }
        if let Value::Database(db) = &base {
            if matches!(key.as_str(), "NumberOfVolums" | "Lock" | "Unlock" | "Open" | "Remove" | "OpenExclusive" | "Create" | "Reindex" | "FindAllValuesByAttribute") {
                return Ok(Value::DatabaseMethod(db.clone(), key));
            }
        }
        if matches!(&base, Value::Volume(..)) && matches!(key.as_str(), "TestIndexes" | "Reindex") {
            return Ok(Value::Native(format!("volume.{key}")));
        }
        if let Value::RichField(text) = &base {
            if matches!(key.as_str(), "InsertText" | "InsertTable" | "Insert" | "TextLength" | "InsertList" | "MarkContext") {
                return Ok(Value::RichMethod(text.clone(),key));
            }
        }
        if key == "GetFontAttrArray" && matches!(&base,Value::Object(o)|Value::ReadOnlyObject(o)
            if matches!(o.borrow().get(&key),Some(Value::Native(v)) if v == "report.text.fonts")) {
            return Ok(Value::Native("report.text.fonts".into()));
        }
        if matches!(base, Value::Document(..) | Value::EditDocument(_) | Value::TempDocument(_))
            && matches!(self.classes.member(&base, &key)?, Some(Value::Function(_))) {
            return Err(Fault::api(7010, ""));
        }
        if let Value::Scalar(scalar) = &base {
            if let Some(value) = self.classes.member(&base, &key)? { return Ok(value); }
            return if key == "toString" && !matches!(**scalar, boxed_scalar::Scalar::NotANumber) {
                Ok(Value::Native("scalar.toString".into()))
            } else { Err(Fault::api(7010, "Unknown method")) };
        }
        match &base {
            Value::Host(h) =>
                return Ok(Value::HostMethod(h.clone(), key)),
            Value::Date(date) if super::date::method(&key) =>
                return Ok(Value::DateMethod(date.clone(), key)),
            // Native FilePath dispatches methods on a call; reading the same
            // name as a property returns undefined, not a bound function.
            Value::FilePath(path) => return Ok(Value::PathMethod(path.clone(), key)),
            Value::File(file) => return Ok(Value::FileMethod(file.clone(), key)),
            Value::LogFile(file) => return Ok(Value::LogMethod(file.clone(), key)),
            Value::DirStat(_) => return Err(Fault::api(7010, "")),
            Value::ReadStream(stream) if stream.borrow().sql.is_some() =>
                return sql_stream::for_call(stream, key),
            Value::ReadStream(stream) if key == "toString" && stream.borrow().virtual_text =>
                return Ok(Value::ReadStreamMethod(stream.clone(), key)),
            Value::ReadStream(stream) => return if matches!(key.as_str(),
                "read" | "readByte" | "readLine" | "reset" | "close" | "copyTo"
                | "Print" | "PrintS" | "write" | "writeByte" | "skip" | "length" | "crc"
                | "Flush" | "remove" | "Erase" | "readBytes" | "readLineUtf8") {
                Ok(Value::ReadStreamMethod(stream.clone(), key))
            } else { Err(Fault::api(7010, "")) },
            Value::HttpOutput if matches!(key.as_str(),
                "read" | "readBytes" | "readByte" | "readLine" | "readLineUtf8" | "reset" | "skip" | "crc" | "copyTo") =>
                return self.member_for_call(self.http_input.clone(), key),
            // Output() exposes the same stream methods as kodweb.  A method
            // call goes through member_for_call, whereas a property read is
            // handled by member above.  Keep both paths bound to the native
            // stream implementation so page headers and bodies can write.
            Value::HttpOutput if matches!(key.as_str(), "Print" | "PrintS" | "write" | "StopBuffMode") =>
                return Ok(Value::Native(format!("stream.{key}"))),
            Value::ReadOnlyObject(o) if shell_host::kind(o).is_some()=>return match key.as_str(){
                "activate" if shell_host::kind(o)==Some(shell_host::LAYOUT)=>Ok(Value::Native("layout.activate".into())),
                "toString"=>Ok(Value::Native("shell.to_string".into())),
                _=>Err(Fault::api(7010,"Unknown method"))
            },
            Value::Native(n) if n=="Shell" => return match key.as_str(){
                "CanExecute"=>Ok(Value::Native("shell.can_execute".into())),
                "MachineName"=>Ok(Value::Native("shell.machine".into())),
                "UserLogin"=>Ok(Value::Native("shell.login".into())),
                "toString"=>Ok(Value::Native("shell.to_string".into())),
                "Execute"=>Ok(Value::Native("attachment.shell".into())),
                "ExecuteStart"=>Ok(Value::Native("shell.stream".into())),
                _=>Err(Fault::api(7010,"Unknown method"))
            },
            Value::Native(n) if n == "Math" => return Ok(Value::Native(format!("Math.{key}"))),
            Value::Array(o) if matches!(key.as_str(), "push" | "unshift" | "pop" | "join" | "sort" | "search" | "concat" | "Delete" | "toString" | "splice" | "slice" | "shift" | "reverse") => return Ok(Value::ArrayMethod(o.clone(), key)),
            Value::OleArray(v) => return Ok(Value::OleArrayMethod(v.clone(),key)),
            Value::Xml(v) => return xml_ole::member_for_call(v,&key),
            Value::List(v) if record_list::method(&key) => return Ok(Value::ListMethod(v.clone(),key)),
            Value::Css(v) if matches!(key.as_str(),"insertRule"|"deleteRule") => return Ok(Value::CssMethod(v.clone(),key)),
            Value::CssRules(_,v) if key=="item" => return Ok(Value::CssMethod(v.clone(),key)),
            _=>{}
        }
        if let Value::Signal(signal) = &base {
            if matches!(key.as_str(), "SwitchOn" | "SwitchOff" | "Wait" | "InfiniteWait") {
                return Ok(Value::SignalMethod(signal.clone(), key));
            }
            return Err(Fault::api(7010, "Object doesn't have '' method"));
        }
        if document_instance::method(&key) {
            match &base {
                Value::Document(oid, scope, props) => return Ok(Value::DocumentMethod(*oid, *scope, key, props.clone())),
                Value::EditDocument(d) => return Ok(Value::EditMethod(d.clone(), key)),
                Value::TempDocument(d) => return Ok(Value::TempMethod(d.clone(), key)),
                _ => {}
            }
        }
        // Native String dispatches named methods directly. Reading s.substring
        // as a value returns undefined; it does not produce a bound function.
        if let Value::String(text) = &base {
            if matches!(key.as_str(), "match" | "replace" | "split" | "charAt" | "charCodeAt" | "substring" | "substr" | "startsWith"
                | "indexOf" | "lastIndexOf" | "trim" | "toLowerCase" | "toUpperCase"
                | "toString" | "localeCompare" | "isDigit" | "isChar" | "translate" | "arg") {
                return Ok(Value::StringMethod(text.clone(), key));
            }
        }
        self.member(base, key)
    }
    fn binary_values(&mut self, op: &str, x: Value, y: Value) -> Result<Value, Fault> {
        if op == "+" && [&x,&y].into_iter().any(|v| matches!(v, Value::Signal(_) | Value::HostMethod(super::host::Handle::Rows(_), _)) ||
            matches!(v, Value::Native(n) if n == "method.unbound") ||
            matches!(v, Value::ReadStream(stream) if {let s = stream.borrow(); s.virtual_text || s.sql.is_some()})) {
            return Err(Fault::api(7002, ""));
        }
        if op == "+" && (matches!(x, Value::Host(_) | Value::HostMethod(..) | Value::Mail(_))
            || matches!(y, Value::Host(_) | Value::HostMethod(..) | Value::Mail(_))) {
            return Err(Fault::api(7002, "Type mismatch"));
        }
        if matches!(op, "==" | "!=" | "===" | "!==") {
            if let (Value::Volume(_,a), Value::Volume(_,b)) = (&x,&y) {
                let equal = if matches!(op, "===" | "!==") {
                    Arc::ptr_eq(&a.instance, &b.instance)
                } else {
                    a.name == b.name
                };
                return Ok(Value::Bool(equal == matches!(op, "==" | "===")));
            }
            if let (Value::RichField(a), Value::RichField(b)) = (&x, &y) {
                if matches!(op, "===" | "!==") && a.borrow().report && b.borrow().report {
                    return Ok(Value::Bool(Rc::ptr_eq(a, b) == (op == "===")));
                }
            }
            if (matches!(&x, Value::Native(n) if n=="Object") && class::name(&y).as_deref()==Some("Object"))
                || (matches!(&y, Value::Native(n) if n=="Object") && class::name(&x).as_deref()==Some("Object")) {
                return Ok(Value::Bool(matches!(op, "==" | "===")));
            }
            if matches!(op, "==" | "!=") && !matches!(x, Value::Null) && !matches!(y, Value::Null) {
                if matches!(&x, Value::Native(n) if n == "method.unbound")
                    || matches!(&y, Value::Native(n) if n == "method.unbound")
                {
                    return Err(Fault::api(7002, ""));
                }
                let descriptor = |v: &Value| matches!(v, Value::Definition(_))
                    || matches!(v, Value::ReadOnlyObject(o) if record_list::is_condition(o) || o.borrow().contains_key("\0field_owner"));
                if matches!(x, Value::List(_) | Value::Host(_) | Value::Mail(_) | Value::Signal(_) | Value::ReadStream(_)) || matches!(y, Value::List(_) | Value::Host(_) | Value::Mail(_) | Value::Signal(_) | Value::ReadStream(_))
                    || descriptor(&x) || descriptor(&y)
                {
                    if !equal(&x, &y) { return Err(Fault::api(7002, "")); }
                    return Ok(Value::Bool(op == "=="));
                }
                if matches!(x, Value::Database(_) | Value::Paths(_) | Value::Application(_)) ||
                    matches!(y, Value::Database(_) | Value::Paths(_) | Value::Application(_)) {
                    if !equal(&x,&y) { return Err(Fault::api(7002, "")); }
                    return Ok(Value::Bool(op == "=="));
                }
                let connection = |v: &Value| matches!(v, Value::Object(o) if matches!(o.borrow().get("\0typename"), Some(Value::String(n)) if &*n.borrow().as_str()=="Connection"));
                if connection(&x) != connection(&y) { return Err(Fault::api(7002, "")); }
                if let Some(result) = self.object_comparison(&x, &y)? {
                    return Ok(Value::Bool(result == (op == "==")));
                }
            }
        }
        if let Some(result) = registry_host::binary(op, &x, &y) { return result; }
        if let Some(result) = ole_array::binary(op, &x, &y) { return result; }
        // Keep ordinary integer/OID arithmetic on the existing fast path.
        if matches!(x, Value::Scalar(_)) || matches!(y, Value::Scalar(_)) {
            if let Some(result) = boxed_scalar::binary(op, &x, &y) { return result; }
        }
        if matches!(op, "<" | ">" | "<=" | ">=" | "==" | "!=") && comparison::has_field(&x, &y) {
            if matches!(op, "==" | "!=") && (matches!(x, Value::Null) || matches!(y, Value::Null)) {
                // A present field is not null, even when its annotation is empty.
                return Ok(Value::Bool(op == "!="));
            }
            // SField compares its annotation, even against a number or date.
            // Numeric/OID comparisons require the script to request .Value.
            let a = comparison::text(&x)?;
            let b = comparison::text(&y)?;
            return Ok(Value::Bool(comparison::test(op, &a, &b)));
        }
        if matches!(x, Value::Decimal(_)) || matches!(y, Value::Decimal(_)) {
            if matches!(op, "==" | "!=")
                && (matches!(x, Value::Null) || matches!(y, Value::Null))
            {
                return Ok(Value::Bool(op == "!="));
            }
            if ["+", "-", "*", "/", "%", "<", ">", "<=", ">=", "==", "!="]
                .contains(&op)
                && !(op == "+"
                    && (matches!(x, Value::String(_)) || matches!(y, Value::String(_))))
            {
                use decimal::LongDouble;
                let as_decimal = |v: &Value| match v {
                    Value::Decimal(d) => Some(*d),
                    _ => LongDouble::from_string(&v.text()).ok(),
                };
                let a = as_decimal(&x).ok_or_else(|| Fault::api(102, ""))?;
                let b = as_decimal(&y).ok_or_else(|| Fault::api(102, ""))?;
                if ["<", ">", "<=", ">=", "==", "!="].contains(&op) {
                    let c = match (a, b) {
                        (LongDouble::Decimal(a), LongDouble::Decimal(b)) => a.cmp(b)?,
                        _ => a.binary()?.cmp(b.binary()?),
                    };
                    return Ok(Value::Bool(match op {
                        "<" => c.is_lt(),
                        ">" => c.is_gt(),
                        "<=" => !c.is_gt(),
                        ">=" => !c.is_lt(),
                        "==" => c.is_eq(),
                        _ => !c.is_eq(),
                    }));
                }
                let result = match (a, b) {
                    (LongDouble::Decimal(a), LongDouble::Decimal(b)) => a.op(op, b)?.into(),
                    _ if op == "%" => return Err(Fault::api(7002, "")),
                    _ => {
                        let n = a.binary()?.arithmetic(op.as_bytes()[0] as char, b.binary()?)
                            .ok_or_else(|| Fault::api(102, ""))?;
                        LongDouble::Binary(n)
                    }
                };
                return Ok(Value::Decimal(result));
            }
        }
        if let Some(result) = null_arithmetic(op, &x, &y) {
            return result;
        }
        if matches!(op, "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>")
            && !(op == "+" && (matches!(x, Value::String(_) | Value::Bool(_)) || matches!(y, Value::String(_) | Value::Bool(_)))) {
            return x.arithmetic_number()?.arithmetic(op, y.arithmetic_number()?)
                .map(Value::Number).map_err(|e| match e {
                    "Division by zero" => Fault::api(7013, ""),
                    "Integer operands required" => Fault::api(7002, ""),
                    _ => Fault::Script(Value::ScriptException(e.into())),
                });
        }
        if let (Value::Number(a), Value::Number(b)) = (&x, &y) {
            let comparison = a.compare(*b);
            let result = match op {
                "<" => Some(comparison == Some(std::cmp::Ordering::Less)),
                ">" => Some(comparison == Some(std::cmp::Ordering::Greater)),
                "<=" => Some(comparison.is_some_and(|c| !c.is_gt())),
                ">=" => Some(comparison.is_some_and(|c| !c.is_lt())),
                "==" => Some(a == b), "!=" => Some(a != b),
                "===" => Some(a.strict_equal(*b)), "!==" => Some(!a.strict_equal(*b)),
                _ => None,
            };
            if let Some(result) = result { return Ok(Value::Bool(result)); }
        }
        match op {
            "instanceof" => {
                if matches!(x, Value::Null) { return Err(Fault::api(7002, "")); }
                if class::name(&y).is_some() || class::is_meta(&y) {
                    return Ok(Value::Bool(self.classes.instance_of(&x, &y)?));
                }
                if let Value::Native(name) = &y {
                    // 5.3 instanceOf tests script prototypes, not the host
                    // object's Rust/native class. Array/Date/Number/String
                    // instances do not acquire a script prototype this way.
                    return match name.as_str() {
                        "Object" => Ok(Value::Bool(matches!(&x, Value::Object(o)
                            if !o.borrow().contains_key("\0prototype")))),
                        "Array" | "Date" | "Number" | "String" | "Boolean" => Ok(Value::Bool(false)),
                        _ => Err(Fault::api(7002, "")),
                    };
                }
                let Value::Function(constructor) = y else {
                    return Err(Fault::api(7002, ""));
                };
                let Some(Value::Object(target)) =
                    constructor.properties.borrow().get("prototype").cloned()
                else {
                    return Err("instanceof constructor prototype is not an object".into());
                };
                let mut current = match x {
                    Value::Object(o) => Some(o),
                    _ => None,
                };
                let mut seen = std::collections::HashSet::new();
                let mut found = false;
                while let Some(object) = current {
                    if !seen.insert(Rc::as_ptr(&object) as usize) || seen.len() > 64 {
                        return Err("prototype chain cycle/depth limit".into());
                    }
                    current = match object.borrow().get("\0prototype") {
                        Some(Value::Object(p)) => Some(p.clone()),
                        _ => None,
                    };
                    if current.as_ref().is_some_and(|p| Rc::ptr_eq(p, &target)) {
                        found = true;
                        break;
                    }
                }
                Ok(Value::Bool(found))
            }
            "<" | ">" | "<=" | ">="
                if comparison::scalar(&x) && comparison::scalar(&y) =>
            {
                let (a, b) = (x.text(), y.text());
                Ok(Value::Bool(comparison::test(op, &a, &b)))
            }
            "in" => match y {
                Value::Paths(_) => Ok(Value::Bool(false)),
                ref v if self.catalog_names.contains(v, &x)? => Ok(Value::Bool(true)),
                ref v if web_request::host_object(v) && class::object_member(&x.text()) => Ok(Value::Bool(true)),
                Value::Object(ref o) | Value::ReadOnlyObject(ref o)
                    if matches!(x.text().as_str(), "At" | "SaveState")
                        && web_request::directory_type(o) == Some("BaseVirtualDir") =>
                    Ok(Value::Bool(true)),
                Value::ReadOnlyObject(ref o) if o.borrow().contains_key("\0globals") =>
                    Ok(Value::Bool(self.global_property(o, &x.text())?.is_some())),
                Value::Null => Err(Fault::api(7002, "")),
                Value::Mail(handle) => {
                    let key = x.text();
                    Ok(Value::Bool(handle.contains(&key) || class::object_member(&key)))
                }
                Value::ReadOnlyObject(o) if shell_host::kind(&o).is_some()=>Ok(Value::Bool(class::object_member(&x.text()) ||
                    (shell_host::kind(&o)==Some(shell_host::LAYOUT) && matches!(x.text().as_str(),"activate"|"languageId")))),
                Value::Native(n) if n=="Shell"=>Ok(Value::Bool(class::object_member(&x.text()) || matches!(x.text().as_str(),
                    "CanExecute"|"Execute"|"ExecuteStart"|"MachineName"|"UserLogin"|"KeyboardLayouts"))),
                Value::Signal(_) => Ok(Value::Bool(matches!(x.text().as_str(), "SwitchOn" | "SwitchOff" | "Wait" | "InfiniteWait"))),
                v if v.document_properties().is_some() => Ok(Value::Bool(
                    document_instance::builtin(&x.text()) || v.document_properties().unwrap().borrow().contains_key(&x.text()))),
                Value::Object(o) => {
                    let name = x.text();
                    Ok(Value::Bool(Self::property(&o, &name)?.is_some()
                        || class::object_member(&name) && (object_slots::tracked(&o.borrow())
                            || class::name(&Value::Object(o.clone())).is_some())))
                }
                Value::Function(f) => {
                    let properties = f.properties.borrow();
                    let key = x.text();
                    let inherited = if let Some(Value::Object(prototype)) =
                        properties.get("prototype")
                    {
                        Self::property(prototype, &key)?.is_some()
                    } else {
                        false
                    };
                    Ok(Value::Bool(properties.contains_key(&key) || inherited))
                }
                // Native array elements are enumerated/indexed separately
                // from named properties. Even a populated element is not `in`.
                Value::Array(o) => Ok(Value::Bool(x.text().parse::<usize>().is_err()
                    && o.borrow().contains_key(&x.text()))),
                Value::Definition(view) => Ok(Value::Bool(view.contains(&x.text()))),
                Value::ReadOnlyObject(o)
                | Value::Database(o)
                | Value::Application(o) => {
                    Ok(Value::Bool(o.borrow().contains_key(&x.text())))
                }
                Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Scalar(_) => Ok(Value::Bool(false)),
                _ => Err("right operand of in must be an object".into()),
            },
            "," | "&&" | "||" => Ok(y),
            "+" if matches!(x, Value::String(_) | Value::Bool(_)) || matches!(y, Value::String(_) | Value::Bool(_)) => {
                // Native concatenation rejects non-finite scalar numbers;
                // explicit String construction/toString uses CRT spellings.
                if matches!(&x, Value::Number(n) if !n.is_finite())
                    || matches!(&y, Value::Number(n) if !n.is_finite()) {
                    return Err(Fault::api(102, ""));
                }
                for value in [&x, &y] {
                    if let Value::Date(date) = value {
                        date.borrow().check_calendar().map_err(|e| Fault::api(786, e))?;
                    }
                }
                let text = self.required_text(&x)? + &self.required_text(&y)?;
                if text.len() > 4 * 1024 * 1024 {
                    return Err("KS string limit".into());
                }
                Ok(Value::String(text.into()))
            }
            "<" => Ok(Value::Bool(x.number()? < y.number()?)),
            ">" => Ok(Value::Bool(x.number()? > y.number()?)),
            "<=" => Ok(Value::Bool(x.number()? <= y.number()?)),
            ">=" => Ok(Value::Bool(x.number()? >= y.number()?)),
            "==" => Ok(Value::Bool(field_equal(&x, &y))),
            "!=" => Ok(Value::Bool(!field_equal(&x, &y))),
            "===" => Ok(Value::Bool(equal(&x, &y))),
            "!==" => Ok(Value::Bool(!equal(&x, &y))),
            _ => Err(format!("unsupported KS binary operator {op}").into()),
        }
    }
    fn eval(&mut self, e: &Expr) -> Result<Value, Fault> {
        self.tick()?;
        match e {
            Expr::Regex(pattern, flags) => {
                if flags.chars().any(|c| !"ims".contains(c)) {
                    return Err(format!("unsupported KS regex flags {flags}").into());
                }
                let re = regex::RegexBuilder::new(&legacy_regex_pattern(pattern))
                    .case_insensitive(flags.contains('i'))
                    .multi_line(flags.contains('m'))
                    .dot_matches_new_line(flags.contains('s'))
                    .size_limit(1024 * 1024)
                    .dfa_size_limit(1024 * 1024)
                    .build()
                    .map_err(|e| format!("unsupported regex: {e}"))?;
                Ok(Value::Regex(Rc::new(workbook_host::Expression::new(re))))
            }
            Expr::String(s) => Ok(Value::String(s.clone().into())),
            Expr::Number(n) => Ok(Value::Number(*n)),
            Expr::Name(n) => self.get(n),
            Expr::Function(name, a, b, locals) => Ok(self.function(name.clone(), a.clone(), b.clone(), true, *locals)),
            Expr::Object(fields) => {
                if fields.len() > 10000 {
                    return Err("KS object member limit".into());
                }
                let mut map = object_slots::empty();
                for (k, e) in fields {
                    let name = k.split('\0').next().unwrap_or_default();
                    object_slots::insert(&mut map, name.to_owned(), self.eval(e)?);
                }
                Ok(Value::Object(Rc::new(RefCell::new(map))))
            }
            Expr::Array(values) => {
                if values.len() > u32::MAX as usize {
                    return Err("KS array limit".into());
                }
                let mut map = HashMap::new();
                for (i, e) in values.iter().enumerate() {
                    map.insert(i.to_string(), self.eval(e)?);
                }
                map.insert("length".into(), Value::numeric(values.len() as f64));
                Ok(Value::Array(Rc::new(RefCell::new(map))))
            }
            Expr::Conditional(c, a, b) => {
                if self.eval(c)?.truth() {
                    self.eval(a)
                } else {
                    self.eval(b)
                }
            }
            Expr::Unary(op, e) => {
                if op == "new" {
                    let Expr::Call(f, args) = e.as_ref() else {
                        return Err("unsupported constructor form".into());
                    };
                    if let Expr::Name(n) = f.as_ref() {
                        match n.as_str() {
                            "OLEarray" => {
                                let values = args.iter().map(|a| self.eval(a)).collect::<Result<Vec<_>, _>>()?;
                                return ole_array::construct(&values);
                            }
                            "OLEobject" | "SynchronousOLEobject" => {
                                let values = args.iter().map(|a| self.eval(a)).collect::<Result<Vec<_>, _>>()?;
                                if self.office.is_some() && values.len() == 1 && values[0].text().eq_ignore_ascii_case("Excel.Application") {
                                    return Ok(workbook_host::application());
                                }
                                return xml_ole::construct(&values);
                            }
                            "File" => {
                                if args.is_empty() || args.len() > 2 {
                                    return Err("File expects path[, create]".into());
                                }
                                let value = self.eval(&args[0])?;
                                if !matches!(value, Value::Null | Value::String(_) | Value::FilePath(_)) {
                                    return Err("File requires a path".into());
                                }
                                let create = args.len() == 2 && self.eval(&args[1])?.truth();
                                return self.open_file(&value.text(), create);
                            }
                            "INetAddr" => {
                                let values = args.iter().map(|a| self.eval(a)).collect::<Result<Vec<_>, _>>()?;
                                return inet_addr::construct(&values);
                            }
                            "FilePath" => {
                                let values = args.iter().map(|a| self.eval(a)).collect::<Result<Vec<_>, _>>()?;
                                let text = super::path::file_path_value(&string_methods::argument(values.first())?);
                                return Ok(Value::FilePath(Arc::new(super::shared_cell::Cell::new(text))));
                            }
                            "Date" => {
                                let mut values = Vec::new();
                                for a in args {
                                    values.push(self.eval(a)?);
                                }
                                let d = match values.as_slice() {
                                    [] => super::date::Date::now()?,
                                    [Value::Date(d)] => d.borrow().clone(),
                                    [Value::String(s)] => {
                                        let text = s.to_string();
                                        super::date::Date::from_script_text(&text)
                                            .map_err(|code| Fault::api(code, text))?
                                    }
                                    [v] => super::date::Date::from_number(v.number()?)?,
                                    v if (3..=7).contains(&v.len()) => {
                                        let mut p = [0, 0, 1, 0, 0, 0, 0];
                                        for (i, x) in v.iter().enumerate() {
                                            let n = x.number()?;
                                            if !n.is_finite() || n.abs() > 10_000_000.0 {
                                                return Err(Fault::Script(Value::String(
                                                    "Date component range".into(),
                                                )));
                                            }
                                            p[i] = n as i64;
                                        }
                                        let date = super::date::Date::from_parts(p)
                                            .map_err(|e| Fault::Script(Value::String(e.into())))?;
                                        date.check_calendar()
                                            .map_err(|e| Fault::Script(Value::String(e.into())))?;
                                        date
                                    }
                                    _ => {
                                        return Err("unsupported Date constructor arguments".into())
                                    }
                                };
                                return Ok(Value::Date(d.handle()));
                            }
                            "Signal" => {
                                let name = match args.first().map(|arg| self.eval(arg)).transpose()? {
                                    None | Some(Value::Null) => String::new(),
                                    Some(value) => value.text(),
                                };
                                for arg in args.iter().skip(1) { self.eval(arg)?; }
                                if name.len() > 1024 || name.contains('\0') {
                                    return Err(Fault::api(7002, ""));
                                }
                                if self.replica_startup {
                                    self.replica_signals.retain(|_, s| s.strong_count() > 0);
                                    if let Some(signal) = self.replica_signals.get(&name).and_then(std::sync::Weak::upgrade) {
                                        return Ok(Value::Signal(signal));
                                    }
                                    if self.replica_signals.len() >= 2048 {
                                        return Err("named Signal limit".into());
                                    }
                                    let signal = std::sync::Arc::new(super::signal::Signal::default());
                                    self.replica_signals.insert(name, std::sync::Arc::downgrade(&signal));
                                    return Ok(Value::Signal(signal));
                                }
                                return Ok(Value::Signal(super::signal::Signal::named(&name)?));
                            }
                            "RTFStylesForKodeks" | "RTFFieldsForKodeks" => {
                                if !args.is_empty() { return Err("RTF mapping constructor expects no arguments".into()); }
                                return Ok(Value::Object(Rc::new(RefCell::new(HashMap::from([
                                    ("addEntry".into(), Value::Native("rtf.mapping".into())),
                                    ("addForHyperlinks".into(), Value::Native("rtf.mapping".into())),
                                    ("addForTOCentries".into(), Value::Native("rtf.mapping".into())),
                                ])))));
                            }
                            "CSSStyleSheet" => {
                                if !args.is_empty() {
                                    return Err("CSSStyleSheet expects no arguments".into());
                                }
                                return Ok(Value::Css(Rc::new(super::shared_cell::LocalCell::new(Vec::new()))));
                            }
                            "KodeksFormatParser"
                            | "KodeksDOMParser"
                            | "KodeksFormatHTMLWriter"
                            | "KodeksFormatRTFWriter"
                            | "NodeLocationInAncestorContainer"
                            | "KodeksTextSections" => {
                                let values = args
                                    .iter()
                                    .map(|a| self.eval(a))
                                    .collect::<Result<Vec<_>, _>>()?;
                                return self.format_object(n, values);
                            }
                            "FormDoc" | "HashFormDoc" => {
                                let values = args
                                    .iter()
                                    .map(|a| self.eval(a))
                                    .collect::<Result<Vec<_>, _>>()?;
                                return self.make_form(n, values);
                            }
                            "Picture" => return Err(Fault::api(7002,"")),
                            "PackingVars" => {
                                let values = args.iter().map(|a|self.eval(a)).collect::<Result<Vec<_>,_>>()?;
                                return self.packing_vars(&values);
                            }
                            "FindAttrs" => {
                                let values=args.iter().map(|a|self.eval(a)).collect::<Result<Vec<_>,_>>()?;
                                return self.find_attrs(&values);
                            }
                            "List" => {
                                if args.len() > 2 {
                                    return Err("List expects [area[, database]]".into());
                                }
                                let area_value = if args.is_empty() {
                                    Value::numeric(65535.0)
                                } else {
                                    self.eval(&args[0])?
                                };
                                let scope = if let Some(arg) = args.get(1) {
                                    let value = self.eval(arg)?;
                                    match value {
                                        Value::Database(o) => Self::db_scope(&o)?,
                                        Value::ReadOnlyObject(ref dir) | Value::Object(ref dir) => {
                                            let Some(Value::Database(o)) = self.path_base(dir)?
                                            else {
                                                return Err(Fault::api(
                                                    7002,
                                                    "Invalid List database",
                                                ));
                                            };
                                            Self::db_scope(&o)?
                                        }
                                        _ => {
                                            return Err(
                                                "List second argument must be DataBase".into()
                                            )
                                        }
                                    }
                                } else {
                                    0
                                };
                                // new List(null, db) is untyped, as is new List().
                                // Area zero is a different, explicit area.
                                self.synchronize_shared_database(scope)?;
                                let untyped = args.is_empty() || matches!(area_value, Value::Null);
                                let area = if untyped { u16::MAX } else { self.list_area(&area_value, scope)? };
                                return Ok(Value::List(Rc::new(super::shared_cell::LocalCell::new(
                                    record_list::RecordList {
                                        scope,
                                        area,
                                        order: None,
                                        conditions: Vec::new(),
                                        condition_error: [0; 3],
                                        literal_substrings: Vec::new(),
                                        query_all: !untyped,
                                        ids: record_list::ListIds::new(None),
                                    },
                                ))));
                            }
                            "Mutex" => {
                                if args.len() > 1 {
                                    return Err("Mutex expects an optional name".into());
                                }
                                let mutex = if let Some(arg) = args.first() {
                                    super::mutex::NamedMutex::new(&self.eval(arg)?.text())?
                                } else {
                                    super::mutex::NamedMutex::unnamed()
                                };
                                let handle = Arc::new(mutex);
                                self.mutex_handles.push(Arc::downgrade(&handle));
                                return Ok(Value::Mutex(handle));
                            }
                            "DataBase" => {
                                if !args.is_empty() {
                                    return Err("DataBase expects no arguments".into());
                                }
                                let scope = self
                                    .dbhost
                                    .as_ref()
                                    .ok_or("DataBase host not configured")?
                                    .borrow_mut()
                                    .create()?;
                                return self.database_for(scope);
                            }
                            "LongDouble" => {
                                if args.len() > 1 {
                                    return Err("LongDouble expects one value".into());
                                }
                                let value = if let Some(arg) = args.first() {
                                    match self.eval(arg)? {
                                        Value::Decimal(d) => return Ok(Value::Decimal(d)),
                                        value => value.text(),
                                    }
                                } else {
                                    "0".into()
                                };
                                return decimal::LongDouble::from_string(&value)
                                    .map(Value::Decimal)
                                    .map_err(|_| Fault::api(102, ""));
                            }
                            "VirtualText" => {
                                if !args.is_empty() {
                                    return Err("VirtualText expects no arguments".into());
                                }
                                let value=InputStream::value(&[]);
                                if let Value::ReadStream(stream)=&value {
                                    stream.borrow_mut().virtual_text=true;
                                    stream.properties.borrow_mut().insert("CharSet".into(),Value::String("".into()));
                                }
                                return Ok(value);
                            }
                            "XMLBaseTagWriter" | "SAXTagFilter" => {
                                let values = args
                                    .iter()
                                    .map(|a| self.eval(a))
                                    .collect::<Result<Vec<_>, _>>()?;
                                return self.report_xml_writer(n, values);
                            }
                            "XMLSAXparser" => {
                                let values = args.iter().map(|a| self.eval(a))
                                    .collect::<Result<Vec<_>, _>>()?;
                                return self.xml_sax_parser(&values);
                            }
                            "Document" => {
                                if args.is_empty() {
                                    return self.new_edit_document();
                                }
                                if !(1..=2).contains(&args.len()) {
                                    return Err(
                                        "Document expects OID[, database] or a database".into()
                                    );
                                }
                                let value = self.eval(&args[0])?;
                                if args.len() == 1 {
                                    if let Value::Database(db) = &value {
                                        // mp_createNewDocument(0) uses Document(currentDb).
                                        // In a read-only snapshot this must use the same
                                        // detached document as the no-argument constructor.
                                        let scope = Self::db_scope(db)?;
                                        if scope == 0 && crate::db::writer::report::active() {
                                            return self.new_edit_document();
                                        }
                                        return self.new_edit_document_in(scope);
                                    }
                                    if matches!(value, Value::Null)
                                        || matches!(value, Value::Number(n) if n == 0.0)
                                    {
                                        return self.new_edit_document_in(0);
                                    }
                                }
                                let scope = if args.len() == 2 {
                                    match self.eval(&args[1])? {
                                        Value::Null => 0,
                                        Value::Database(o) => Self::db_scope(&o)?,
                                        Value::Object(o) | Value::ReadOnlyObject(o) => {
                                            let Some(Value::Database(base)) = self.path_base(&o)? else {
                                                return Err(Fault::api(7002, "Invalid Document database"));
                                            };
                                            Self::db_scope(&base)?
                                        }
                                        _ => {
                                            return Err(
                                                "Document requires a DataBase argument".into()
                                            )
                                        }
                                    }
                                } else {
                                    0
                                };
                                let oid = value.number()?;
                                // Native /users creates an unsaved UserBase
                                // record with Document(0, UserBase).
                                if oid == 0.0 && args.len() == 2 {
                                    return self.new_edit_document_in(scope);
                                }
                                if !oid.is_finite()
                                    || oid <= 0.0
                                    || oid > u32::MAX as f64
                                    || oid.fract() != 0.0
                                {
                                    return Err(Fault::Script(Value::String(
                                        "invalid Document OID".into(),
                                    )));
                                }
                                return self.open_document(oid as u32, scope);
                            }
                            "Array" => {
                                let values = args
                                    .iter()
                                    .map(|a| self.eval(a))
                                    .collect::<Result<Vec<_>, _>>()?;
                                // KS treats constructor arguments as elements, including
                                // one numeric argument. It is not JavaScript Array(length).
                                let length = values.len();
                                let mut fields: HashMap<_, _> = values.into_iter().enumerate()
                                    .map(|(i, v)| (i.to_string(), v)).collect();
                                fields.insert("length".into(), Value::numeric(length as f64));
                                return Ok(Value::Array(Rc::new(RefCell::new(fields))));
                            }
                            "FontAttribute" => {
                                if !args.is_empty() {
                                    return Err("FontAttribute expects no arguments".into());
                                }
                                let mut o = HashMap::new();
                                o.insert("\0font_attribute".into(), Value::Bool(true));
                                for name in ["bold", "italic", "underline", "strikeout"] {
                                    o.insert(name.into(), Value::Bool(false));
                                }
                                o.insert(
                                    "color".into(),
                                    Value::Object(Rc::new(RefCell::new(HashMap::from([
                                        ("red".into(), Value::numeric(0.0)),
                                        ("green".into(), Value::numeric(0.0)),
                                        ("blue".into(), Value::numeric(0.0)),
                                    ])))),
                                );
                                return Ok(Value::Object(Rc::new(RefCell::new(o))));
                            }
                            "Object" => {
                                for arg in args { self.eval(arg)?; }
                                return Ok(Value::Object(Rc::new(RefCell::new(object_slots::empty()))));
                            }
                            _ => {}
                        }
                    }
                    let constructor = self.eval(f)?;
                    if let Some(kind) = class::name(&constructor) {
                        if matches!(kind.as_str(), "Mail" | "Message") {
                            for arg in args { self.eval(arg)?; }
                            return Ok(Value::Mail(mail_object::Handle::new(&kind)));
                        }
                        let name = if kind == "number" { "Number" } else { &kind };
                        let values = args.iter().map(|a| self.eval(a)).collect::<Result<Vec<_>, _>>()?;
                        let expressions = (0..values.len()).map(|i| Expr::Name(format!("\0compiled{i}"))).collect();
                        // Reuse ordinary host constructors, including their
                        // argument checks, instead of a second construction API.
                        return self.compiled_expression(values, Expr::Unary("new".into(), Box::new(Expr::Call(Box::new(Expr::Name(name.into())), expressions))));
                    }
                    if let Value::Native(name) = &constructor {
                        if matches!(name.as_str(), "Number" | "Boolean") {
                            let values = args.iter().map(|a| self.eval(a)).collect::<Result<Vec<_>, _>>()?;
                            return boxed_scalar::construct(name, &values);
                        }
                    }
                    if matches!(&constructor, Value::Native(name) if name == "String") {
                        // Native String is a class, including when referenced
                        // through a variable. Evaluate every argument before
                        // construction; only the first supplies the text.
                        let values = args.iter().map(|a| self.eval(a)).collect::<Result<Vec<_>, _>>()?;
                        if matches!(values.first(), Some(Value::Array(_) | Value::OleArray(_) | Value::Object(_) | Value::RegistryKey(_) | Value::RegistryValue(_))) {
                            return Err(Fault::api(7002, "Type mismatch"));
                        }
                        return Ok(Value::String(values.first().map(Value::text).unwrap_or_default().into()));
                    }
                    if let Value::Function(f) = constructor {
                        let mut values = Vec::new();
                        for a in args {
                            values.push(self.eval(a)?);
                        }
                        return self.construct_user(f, &values);
                    }
                    // KS evaluates arguments even when the target cannot be
                    // constructed. Keep this order in source and bytecode.
                    for argument in args {
                        self.eval(argument)?;
                    }
                    if matches!(constructor, Value::Null) { return Err(Fault::api(7002, "")); }
                    if matches!(constructor, Value::Number(_) | Value::Bool(_))
                        || matches!(&constructor, Value::Native(n) if n == "method.unbound") {
                        return Err(Fault::api(7002, "Type mismatch"));
                    }
                    return Err(Fault::api(7010, format!("constructor not implemented: {f:?}")));
                }

                if op == "delete" {
                    if let Expr::Name(name) = e.as_ref() {
                        for scope in self.scopes.iter().rev() {
                            if self.scopes.len() > 1 && Rc::ptr_eq(scope, &self.scopes[0]) { continue; }
                            if scope.borrow().contains_key(name) {
                                if Rc::ptr_eq(scope, &self.scopes[0]) && self.global_is_shared(name) {
                                    self.shared_globals.delete(name)?;
                                }
                                let mutation = shared_graph::Mutation::begin(Some(scope), Some(name))?;
                                scope.borrow_mut().remove(name);
                                return mutation.finish(Ok(Value::Null));
                            }
                        }
                        let receiver = self.scopes.first().and_then(|s| s.borrow().get("this").cloned());
                        if let Some(Value::Object(receiver)) = receiver {
                            if Self::property(&receiver, name)?.is_some() {
                                let mutation = shared_graph::Mutation::begin(Some(&receiver), Some(name))?;
                                receiver.borrow_mut().remove(name);
                                return mutation.finish(Ok(Value::Null));
                            }
                        }
                        if self.scopes.len() > 1 && self.scopes[0].borrow().contains_key(name) {
                            if self.global_is_shared(name) { self.shared_globals.delete(name)?; }
                            let scope = &self.scopes[0];
                            let mutation = shared_graph::Mutation::begin(Some(scope), Some(name))?;
                            scope.borrow_mut().remove(name);
                            return mutation.finish(Ok(Value::Null));
                        }
                        if let Some(base) = self.with_objects.last().cloned() {
                            return self.delete_member(base, name.clone());
                        }
                        return Ok(Value::Null);
                    }
                    let Expr::Member(base, key) = e.as_ref() else {
                        return Err("delete requires a property".into());
                    };
                    let base = self.eval(base)?;
                    let named = key.member_name().is_some();
                    let key = self.eval(key)?;
                    if Self::invalid_array_delete(&base, &key) { return Err(boxed_scalar::mismatch()); }
                    let key = if named { Self::property_key(&base,key) } else { self.indexed_key(&base,key)? };
                    return self.delete_member(base, key);
                }
                if op == "void" {
                    self.eval(e)?;
                    return Ok(Value::Null);
                }
                if matches!(op.as_str(), "++" | "--" | "post++" | "post--") {
                    let location = match e.as_ref() {
                        Expr::Name(_) => None,
                        Expr::Member(base, key) => {
                            let base = self.eval(base)?;
                            let key = self.expression_key(&base, key)?;
                            Some((base, key))
                        }
                        _ => return Err("increment requires a variable or property".into()),
                    };
                    let old = if let Some((obj, key)) = &location {
                        self.member(obj.clone(), key.clone())?
                    } else {
                        self.eval(e)?
                    };
                    if matches!(old,Value::Null){return Err(Fault::api(7002,"Increment requires a numeric value"));}
                    let new = self.binary_values("+", old.clone(), Value::integer(if op.ends_with("++") { 1 } else { -1 }))?;
                    if let Some((obj, key)) = location {
                        self.assign_member(obj, key, new.clone())?;
                    } else {
                        self.assign(e, new.clone())?;
                    }
                    // kodweb 5.3 returns the decremented value for postfix --,
                    // but the previous value for postfix ++ (native probes).
                    return Ok(if op == "post++" {
                        old
                    } else {
                        new
                    });
                }
                let v = self.eval(e)?;
                if matches!(v, Value::OleArray(_)) {
                    if op == "+" { return Ok(v); }
                    if op == "typeof" { return Ok(Value::String("OLEarray".into())); }
                }
                if let Value::Scalar(scalar) = &v {
                    if op == "+" { return Ok(v); }
                    if op == "typeof" { return Ok(Value::String(scalar.kind().into())); }
                }
                if op == "typeof" {
                    if matches!(v, Value::Signal(_)) { return Ok(Value::String("Signal".into())); }
                    if let Value::Mail(handle) = &v { return Ok(Value::String(handle.name().into())); }
                    if let Value::Object(obj)=&v {
                        let table=obj.borrow();
                        if let Some(Value::String(kind))=table.get("\0report_collection"){
                            let ty=match kind.borrow().as_str() {
                                "rows"=>Some("TableRows"),
                                "cells"=>Some("TableRow"),
                                "parts"=>Some("TableCell"),
                                _=>None
                            };
                            if let Some(ty)=ty {return Ok(Value::String(ty.into()));}
                        }
                        if table.contains_key("\0table_object"){return Ok(Value::String("TableObject".into()));}
                    }
                    if let Value::Definition(view) = &v {
                        return Ok(Value::String(view.type_name().into()));
                    }
                    if let Value::Native(name) = &v {
                        let kind = match name.as_str() {
                            n if n.starts_with("report.collection.")=>Some("undefined"),
                            "String" | "Number" | "Boolean" | "Array" | "Object" => Some("Class"),
                            "Math" => Some("Math"),
                            "Shell"=>Some("Shell"),
                            "eval" | "parseInt" | "parseFloat" | "method.unbound" => Some("undefined"),
                            _ => None,
                        };
                        if let Some(kind) = kind { return Ok(Value::String(kind.into())); }
                    }
                    if matches!(v, Value::HostMethod(super::host::Handle::Rows(_), _)) {
                        return Ok(Value::String("undefined".into()));
                    }
                    if matches!(&v, Value::Object(o)|Value::ReadOnlyObject(o) if o.borrow().contains_key("\0text_object") || o.borrow().contains_key("\0fonts")) {
                        return Ok(Value::String("TextObject".into()));
                    }
                    if matches!(&v, Value::ReadStream(stream) if stream.borrow().sql.is_some()) {
                        return Ok(Value::String("SQLStream".into()));
                    }
                    if matches!(&v, Value::ReadStream(stream) if stream.text_cursor.is_some() || stream.properties.borrow().contains_key("\0text_stream")) {
                        return Ok(Value::String("TextStream".into()));
                    }
                    if matches!(&v, Value::Array(o) if o.borrow().contains_key("\0holder")) {
                        return Ok(Value::String("Holder".into()));
                    }
                    if matches!(v, Value::FormTab(_)) { return Ok(Value::String("FormInfo".into())); }
                    if matches!(v, Value::List(_)) { return Ok(Value::String("List".into())); }
                    if matches!(v, Value::Application(_)) { return Ok(Value::String("Application".into())); }
                    if matches!(v, Value::Paths(_)) { return Ok(Value::String("Paths".into())); }
                    if matches!(v, Value::DirStat(_)) { return Ok(Value::String("DirStat".into())); }
                    if matches!(&v, Value::Array(o) if o.borrow().contains_key("\0dir_list")) {
                        return Ok(Value::String("DirList".into()));
                    }
                    if let Value::ReadOnlyObject(object) = &v {
                        if let Some(Value::String(kind)) = object.borrow().get("\0typename") {
                            return Ok(Value::String(kind.clone()));
                        }
                    }
                    if matches!(v, Value::HashedData(_)) { return Ok(Value::String("SynchronousOLEobject".into())); }
                    if matches!(v, Value::Xml(_)) { return Ok(Value::String("SynchronousOLEobject".into())); }
                    let field = match &v { Value::StoredField(f)=>Some(f.clone()), Value::WritableField(f)=>Some(std::sync::Arc::new(f.snapshot()?)), _=>None };
                    if field.is_some_and(|f|f.data().wire_type==5) {return Ok(Value::String("LinkField".into()));}
                    if let Value::Host(host) = &v {
                        return Ok(Value::String(host.type_name().into()));
                    }
                    if let Value::Object(object) = &v {
                        if let Some(Value::String(name)) = object.borrow().get("\0typename") {
                            return Ok(Value::String(name.clone()));
                        }
                        if object.borrow().contains_key("\0constructor") {
                            return Ok(Value::String("".into()));
                        }
                    }
                }
                match op.as_str(){"~"=>Ok(Value::integer(!v.arithmetic_number()?.integer().ok_or_else(||Fault::api(7002, "Integer operand required"))?)),"!"=>Ok(Value::Bool(!v.truth())),"-"=>Ok(Value::Number(v.arithmetic_number()?.neg())),"+"=>Ok(Value::Number(v.arithmetic_number()?)),"typeof"=>Ok(Value::String(match v{Value::RegistryKey(ref key) if key.root=>"RegistryRoot",Value::RegistryValue(_)=>"RegistryValue",Value::EditDocument(_)|Value::TempDocument(_)=>"Document",Value::WritableField(f)=>document_fields::field_type_name(f.kind()?),Value::StoredField(f)=>document_fields::field_type_name(f.data().wire_type),Value::RichField(_)|Value::TextField(_)=>"TextFld",Value::ReadStream(_)|Value::TextStream(_)|Value::RichStream(_)|Value::LogFile(_)|Value::File(_)|Value::HttpOutput=>"Stream",Value::Date(_)=>"Date",Value::Database(_)=>"DataBase",Value::Host(super::host::Handle::Rows(_))=>"JDBCResult",Value::Null=>"undefined",Value::ScriptException(_)|Value::ApiException(_,_)=>"Error",Value::InetAddr(_)=>"INetAddr",Value::FilePath(_)=>"FilePath",Value::String(_)=>"String",Value::Decimal(_)=>"LongDouble",Value::Number(_)=>"number",Value::Bool(_)=>"boolean",Value::Array(_)=>"Array",Value::Arguments(_)=>"Arguments",Value::Document(..)=>"Document",Value::Volume(_,_)=>"Volume",Value::Object(ref o) if matches!(&self.scopes[0].borrow()["this"],Value::Object(g) if Rc::ptr_eq(g,o))=>"BaseVirtualDir",Value::Object(_)=>"Object",Value::Function(..)=>"Function",_=>"Object"}.into())),_=>Err(format!("unsupported KS unary operator {op}").into())}
            }
            Expr::Binary(op, a, b) => {
                if op == "=" || matches!(op.as_str(), "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=" | ">>>=") {
                    // Resolve the destination once, before the RHS. In
                    // a[index++] += f(), both the index and f run only once.
                    let location = match a.as_ref() {
                        Expr::Name(_) => None,
                        Expr::Member(base, key) => {
                            let base = self.eval(base)?;
                            let key = self.expression_key(&base, key)?;
                            Some((base, key))
                        }
                        _ => return Err("invalid assignment target".into()),
                    };
                    let v = if op == "=" { self.eval(b)? } else {
                        // Native KS keeps a reference on its operand stack:
                        // x += (x = 7) reads the updated x, then adds 7.
                        let rhs = self.eval(b)?;
                        let old = if let Some((obj, key)) = &location {
                            self.member(obj.clone(), key.clone())?
                        } else { self.eval(a)? };
                        self.binary_values(&op[..op.len()-1], old, rhs)?
                    };
                    if let Some((obj, key)) = location {
                        self.assign_member(obj, key, v.clone())?;
                    } else { self.assign(a, v.clone())?; }
                    return Ok(v);
                }
                let x = self.eval(a)?;
                if op == "&&" && !x.truth() || op == "||" && x.truth() {
                    return Ok(x);
                }
                let y = self.eval(b)?;
                self.binary_values(op, x, y)
            }
            Expr::Member(base, key) => {
                let base = self.eval(base)?;
                let key = self.expression_key(&base,key)?;
                self.read_member(base, key)
            }
            Expr::Call(f, args) => {
                let expression = !matches!(f.as_ref(), Expr::Name(_) | Expr::Member(..));
                let (f, receiver, label) = if let Expr::Member(base, key) = f.as_ref() {
                    let base = self.eval(base)?;
                    let indexed = key.member_name().is_none();
                    let key = self.expression_key(&base, key)?;
                    let value = self.invoked_member(&base, &key, indexed)?;
                    // Native KS dispatch tables (Classifier.modeFormList) keep
                    // the calling object's this when invoking an array item.
                    let receiver =
                        if matches!(value, Value::Function(_)) && Self::implicit_receiver(&base) {
                            None
                        } else {
                            Some(base)
                        };
                    (value, receiver, key)
                } else {
                    let label = if let Expr::Name(n) = f.as_ref() {
                        n.clone()
                    } else {
                        "expression".into()
                    };
                    let (value, receiver) = if let Expr::Name(name) = f.as_ref() {
                        self.name_for_call(name)?
                    } else { (self.eval(f)?, None) };
                    (value, receiver, label)
                };
                let mut values = Vec::new();
                for a in args {
                    values.push(self.eval(a)?);
                }
                if expression && Self::invalid_call_value(&f) {
                    return Err(Fault::api(7021, ""));
                }
                match f {
                    Value::Function(f) => self.invoke(f, values, receiver, label),
                    f => self.call_host(f, values, receiver, label),
                }
            }
        }
    }
    fn import_sql_scope(&self, host: &super::host::Handle) -> Result<(), Fault> {
        if let (Some(scope), Some(database)) = (host.scope_handle(), &self.dbhost) {
            database.borrow_mut().import_scope(&scope)?;
        }
        Ok(())
    }

    // Both bytecode tiers use the same cursor, mount checks, error mapping
    // and value conversions. Constant KS arguments can borrow the program.
    fn sql_call(
        &mut self,
        host: &super::host::Handle,
        method: &str,
        args: &[super::host::Arg<'_>],
    ) -> Result<Value, Fault> {
        let bound_list = if method == "execute" {
            host.bound_list().map(|binding| self.statement_members(&binding)).transpose()?
        } else {
            None
        };
        let query = |scope, sql: &str| {
            if let Some(host) = &self.dbhost {
                if let Some(list)=&bound_list {return host.borrow().select_list(sql,list);}
                host.borrow().select_cursor(scope, sql)
            } else {
                if scope != 0 {
                    return Err("independent DataBase host not configured".into());
                }
                if super::sql::parse(sql)?.projection.has_fields() {
                    return Err("SQL field projection requires database context".into());
                }
                Ok(super::host::QueryData {
                    area: None,
                    oids: self.query.as_ref().ok_or("SQL requires database context")?(sql)?,
                    cells: vec![],
                    ..Default::default()
                })
            }
        };
        let database = self.dbhost.as_ref().map(|h| h.borrow());
        // A scalar getter can follow an unsaved edit through getObject
        // on the same row. Do not hold a cursor lock while reading KS fields.
        let edited = if super::host::row_getter(method) { self.row_documents.edited_row(host) } else { None };
        let result = host.call_with_database(method, args, &query,
            database.as_ref().map(|h| &***h), edited).map_err(|e| {
            if let Some((code, text)) = super::host::error_parts(&e) {
                return Fault::api(code, text);
            }
            let syntax=e.strip_prefix("CONTAINS syntax (").and_then(|s| s.split_once(')'))
                .and_then(|(code, text)|code.parse::<u32>().ok().filter(|c|(720..=728).contains(c)).map(|c|(c,text.strip_prefix(':').unwrap_or(text))));
            if let Some((code,text))=syntax {
                Fault::api(code, text)
            } else {Fault::Host(e)}
        })?;
        drop(database);
        if matches!(method, "next" | "prev" | "absolute" | "beforeFirst" | "afterLast" | "_searchByPrefix") {
            self.row_documents.moved(host);
        }
        use super::host::ResultValue as H;
        Ok(match result {
            H::Null => Value::Null,
            H::Bool(v) => Value::Bool(v),
            H::BoxedBool(v) => boxed_scalar::Scalar::Boolean(v).value(),
            H::UndefinedElement => array([Value::Null]),
            H::Number(v) => Value::numeric(v),
            H::Date(value) => Value::Date(value.as_date().handle()),
            H::DateArray(items) => {
                let mut map = HashMap::new();
                map.insert("length".into(), Value::numeric(items.len() as f64));
                for (i, value) in items.into_iter().enumerate() {
                    map.insert(
                        i.to_string(),
                        Value::Date(value.as_date().handle()),
                    );
                }
                Value::Array(Rc::new(RefCell::new(map)))
            }
            H::Decimal(bytes) => Value::Decimal(decimal::LongDouble::from_row(&bytes)?),
            H::NumericExpression(n, many) => {
                let n = Value::Decimal(decimal::LongDouble::sql(n));
                if many { array([n]) } else { n }
            }
            H::DecimalArray(items) => {
                let mut map = HashMap::new();
                map.insert("length".into(), Value::numeric(items.len() as f64));
                for (i, b) in items.iter().enumerate() {
                    map.insert(
                        i.to_string(),
                        Value::Decimal(decimal::LongDouble::from_row(b)?),
                    );
                }
                Value::Array(Rc::new(RefCell::new(map)))
            }
            H::String(v) => Value::String(v.into()),
            H::Object(oid, scope, image, revision, generation) => {
                self.cursor_document(host, generation, oid, scope, image, revision)
            }
            H::EmptyStream => sql_stream::empty(),
            H::FieldStream { oid, scope, field, kind, all, image } => {
                let record = match image { Some(img) => img, None => Arc::new(self.read_document(oid, scope)?) };
                sql_stream::fields(&record, field, kind, all)?
            }
            H::Annotation(oid, scope) => {
                let html = self.sql_annotation_html(oid, scope)?;
                // fragment emits <BR> followed by a source newline.
                // That newline is HTML whitespace, not a second line
                // in the JDBC annotation stream.
                static BR: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
                static TAGS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
                let lines = BR
                    .get_or_init(|| regex::Regex::new("(?i)<br\\s*/?>\\r?\\n?").unwrap())
                    .replace_all(&html, "\n");
                let text = TAGS
                    .get_or_init(|| regex::Regex::new("(?s)<[^>]*>").unwrap())
                    .replace_all(&lines, "")
                    .replace("&nbsp;", " ")
                    .replace("&quot;", "\"")
                    .replace("&#39;", "'")
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&");
                let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(&text);
                if bad {
                    return Err("annotation encoding".into());
                }
                InputStream::from_bytes(bytes.into_owned(), Some(sql_stream::Source::Empty))
            }
            H::Handle(h) => {
                if let Some(db) = &self.dbhost { h.bind_scope(&**db.borrow()); }
                Value::Host(h)
            },
            H::StringArray(items) => {
                let len = items.len();
                let mut map = items
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| (i.to_string(), Value::String(s.into())))
                    .collect::<HashMap<_, _>>();
                map.insert("length".into(), Value::numeric(len as f64));
                Value::Array(Rc::new(RefCell::new(map)))
            }
            H::IntArray(items) => {
                let len = items.len();
                let mut map = items
                    .into_iter()
                    .enumerate()
                    .map(|(i, n)| (i.to_string(), Value::numeric(n as f64)))
                    .collect::<HashMap<_, _>>();
                map.insert("length".into(), Value::numeric(len as f64));
                Value::Array(Rc::new(RefCell::new(map)))
            }
        })
    }

    fn call_host(
        &mut self,
        f: Value,
        values: Vec<Value>,
        receiver: Option<Value>,
        label: String,
    ) -> Result<Value, Fault> {
        if let Value::DatabaseMethod(o, _) = &f { self.synchronize_shared_database(Self::db_scope(o)?)?; }
        for value in &values {
            if let Value::Database(o) = value { self.synchronize_shared_database(Self::db_scope(o)?)?; }
        }
        let properties = match &f {
            Value::FileMethod(file,_)=>Some(file.properties.clone()),
            Value::DocumentMethod(_,scope,_,p) => { self.synchronize_shared_database(*scope)?; Some(p.clone()) },
            Value::TempMethod(d, _) => Some(d.properties.clone()),
            Value::EditMethod(d, _) => { self.synchronize_shared_database(d.borrow().scope)?; Some(d.properties.clone()) },
            _ => None,
        };
        // A read must not publish the entire shared array back to other KS
        // workers. Local mutation paths invalidate or extend their own index.
        let tracked = match &f {
            Value::ArrayMethod(o, method) if matches!(method.as_str(),
                "search" | "slice" | "concat" | "join" | "toString") => {
                shared_graph::refresh(o)?;
                None
            }
            Value::ArrayMethod(o, _) => Some(o),
            _ => properties.as_ref(),
        };
        let mutation = shared_graph::Mutation::begin(tracked, None)?;
        let result = self.call_host_inner(f, values, receiver, label.clone());
        mutation.finish(result)
    }
    fn call_host_inner(
        &mut self, f: Value, values: Vec<Value>, receiver: Option<Value>, label: String,
    ) -> Result<Value, Fault> {
        let result = (|| {
        match &f {
            Value::DocumentMethod(oid, scope, key, p) if document_view::query(key) =>
                return self.inspect_document(Value::Document(*oid, *scope, p.clone()), key),
            Value::EditMethod(d, key) if document_view::query(key) =>
                return self.inspect_document(Value::EditDocument(d.clone()), key),
            Value::TempMethod(d, key) if document_view::query(key) =>
                return self.inspect_document(Value::TempDocument(d.clone()), key),
            _ => {}
        }
        if class::name(&f).is_some() { return Err(Fault::api(7010, "")); }
        if matches!(&receiver, Some(Value::ReadOnlyObject(o)) if record_list::is_condition(o)) {
            return if label == "toString" { Ok(Value::Null) } else { Err(Fault::api(7010, "")) };
        }
        if let Some(Value::HashedData(object)) = &receiver {
            return hashed_data::call(object, &label, &values);
        }
        if let Some(Value::Mail(handle)) = &receiver {
            return handle.call(self, &label, &values);
        }
        // A plain List has no cached alternative annotation. CRC zero selects
        // the same document name as the property form used by unsorted lists.
        if label == "Name" && matches!(receiver, Some(Value::Document(..)))
            && matches!(values.as_slice(), [Value::Number(n)] if *n==0.0) {
            return Ok(f);
        }
        // SField exposes toString through native method dispatch, while reading
        // the property itself returns undefined. It returns the annotation
        // (including link names), and native ignores surplus arguments.
        if label == "toString" {
            match receiver.as_ref() {
                Some(value) if matches!(f, Value::Null) && web_request::host_object(value) => return Ok(Value::Null),
                Some(Value::Paths(_)) => return Ok(Value::Null),
                Some(value) if class::name(value).is_some() => return Ok(Value::String(value.text().into())),
                // Built-in Object.toString is callable but has no property
                // value. Even a null slot shadows it once explicitly assigned.
                Some(Value::Object(o)) if matches!(f, Value::Null)
                    && (object_slots::tracked(&o.borrow()) || o.borrow().contains_key("\0constructor"))
                    && Self::property(o, "toString")?.is_none() => return Ok(Value::Null),
                Some(Value::InetAddr(a)) => return Ok(Value::String(a.first().into())),
                Some(Value::List(_) | Value::Definition(_)) => return Ok(Value::Null),
                Some(Value::StoredField(field)) => return Ok(Value::String(field.display.clone().into())),
                Some(Value::WritableField(field)) => return Ok(Value::String(field.snapshot()?.display.into())),
                _ => {},
            }
        }
        match f {
            Value::OleArray(_) => Err(Fault::api(7010, "OLEarray is not callable")),
            Value::OleArrayMethod(array, method) => ole_array::call(&array, &method, &values),
            Value::HashedDataMethod(object, method) => hashed_data::call(&object, &method, &values),
            Value::XmlMethod(object, method) => self.xml_ole_call(object, &method, &values),
            Value::EditMethod(doc, method) => self.edit_call(doc, &method, &values),
            Value::StoredFieldMethod(field, method) => {
                if method == "MarkContext" {
                    if values.is_empty() || values.len() > 3 {
                        return Err("MarkContext expects text[, positions, advanced]".into());
                    }
                    let key = (field.scope, field.oid, field.index);
                    self.context_marks.remove(&key);
                    let Some(pattern) =
                        context_mark::pattern_at(&values[0].text(), self.data_root.as_deref())?
                    else {
                        return Ok(Value::Bool(false));
                    };
                    if values
                        .get(1)
                        .is_some_and(|v| !matches!(v, Value::Null) && !v.text().trim().is_empty())
                    {
                        return Err("context position highlighting is not implemented".into());
                    }
                    let html = self.rich_html(&Value::StoredField(field))?;
                    let (_, count) = context_mark::highlight(&html, &pattern)?;
                    if count > 0 {
                        self.context_marks.insert(key, pattern);
                    }
                    return Ok(Value::Bool(count > 0));
                }
                if method == "TextLength" {
                    return Ok(Value::numeric(
                        crate::document::bytes(field.data())?.len() as f64
                    ));
                }
                if values.is_empty() || values.len() > 2 {
                    return Err("ToStream expects stream[, format]".into());
                }
                let format=values.get(1).map(Value::text).unwrap_or_default();
                if !format.is_empty() && !format.eq_ignore_ascii_case("text") && !format.eq_ignore_ascii_case("rtf") {
                    return Err("ToStream format not implemented".into());
                }
                // A text stream contains characters, not the KText font-run
                // delimiters. In particular XML attribute names can follow a
                // formatting delimiter in stored registry definitions.
                let plain: Vec<u8> = if format.eq_ignore_ascii_case("rtf") { crate::rich_text::rtf(field.data(), "")? } else {crate::document::bytes(field.data())?
                    .iter()
                    .copied()
                    .filter(|b| !matches!(b, 0 | 1))
                    .collect()};
                let bytes = plain.as_slice();
                match &values[0] {
                    Value::ReadStream(s) => {
                        let mut s = s.borrow_mut();
                        if s.closed {
                            return Err("stream closed".into());
                        }
                        if s.data.len() + bytes.len() > 16 * 1024 * 1024 {
                            return Err("stream size limit".into());
                        }
                        // ToStream fills a readable virtual stream; writing does not consume its read cursor.
                        s.data.extend_from_slice(bytes);
                    }
                    Value::HttpOutput => self.write(&crate::db::decode(bytes))?,
                    _ => return Err("ToStream target must be a Stream".into()),
                }
                Ok(Value::Null)
            }
            Value::SignalMethod(s, method) => {
                if method == "Wait" {
                    let Some(Value::Number(Number::Integer(n))) = values.first() else {
                        return Err(Fault::api(7002, ""));
                    };
                    Ok(Value::Bool(s.wait(*n as u32)?))
                } else if method == "InfiniteWait" {
                    s.wait_infinite()?;
                    Ok(Value::Null)
                } else {
                    s.switch(method == "SwitchOn")?;
                    Ok(Value::Null)
                }
            }
            Value::LogMethod(file, method) => {
                match method.as_str() {
                    "toString" => return Ok(Value::String(file.name.clone().into())),
                    "isDirectory" => return Ok(Value::Bool(false)),
                    _ => {}
                }
                if method == "read" && stream_codec::is_target(&values) {
                    return self.read_serialized_file(&file, &values[0]);
                }
                if method == "write" {
                    use std::io::{Seek, Write};
                    let data = stream_codec::write(self, &values, stream_codec::TextEncoding::Raw)?;
                    let _log = file.lock_log()?;
                    let mut handle = file.file.borrow_mut();
                    let output = handle.as_mut().ok_or("file closed")?;
                    if file.is_log() { output.seek(std::io::SeekFrom::End(0)).map_err(|e| e.to_string())?; }
                    if output.stream_position().map_err(|e|e.to_string())?.saturating_add(data.len() as u64) > 16 * 1024 * 1024 {
                        return Err("KS serialized file size limit".into());
                    }
                    output.write_all(&data).and_then(|_| output.flush()).map_err(|e|e.to_string())?;
                    return Ok(Value::Null);
                }
                if method == "copyTo" { return self.copy_writable_file(&file, &values); }
                use std::io::{Seek, Write};
                let _guard = file.lock_log()?;
                let is_log = file.is_log();
                let utf8 = file.charset.borrow().as_str() == "utf-8";
                let mut handle = file.file.borrow_mut();
                if method == "close" && values.is_empty() {
                    if let Some(file) = handle.as_mut() {
                        file.flush().and_then(|_| file.sync_all()).map_err(|e| e.to_string())?;
                    }
                    handle.take();
                    if let Some(dest) = &file.publication {
                        dest.borrow_mut().take();
                    }
                    return Ok(Value::Null);
                }
                let Some(file) = handle.as_mut() else {
                    return if matches!(method.as_str(), "Flush" | "commit") {
                        Ok(Value::Bool(false))
                    } else {
                        Err(Fault::api(7002, "File closed"))
                    };
                };
                if is_log && matches!(method.as_str(), "writeByte" | "Print" | "PrintS") {
                    file.seek(std::io::SeekFrom::End(0)).map_err(|e|e.to_string())?;
                }
                match method.as_str() {
                    "reset" => {
                        file.seek(std::io::SeekFrom::Start(0)).map_err(|e|e.to_string())?;
                        Ok(Value::Bool(true))
                    }
                    "Flush" | "commit" => {
                        file.flush().and_then(|_| file.sync_all()).map_err(|e| e.to_string())?;
                        Ok(Value::Bool(true))
                    }
                    "read" | "readBytes" | "readLine" | "readLineUtf8" | "readByte" => file_access::WriteFile::read(file,&method,&values,utf8),
                    "writeByte" => {
                        let n = stream_read::integer(&values)? as u8;
                        file.write_all(&[n])
                            .map_err(|e| e.to_string())?;
                        Ok(Value::Bool(true))
                    }
                    "lastModified" => file_access::WriteFile::last_modified(&file.metadata().map_err(|e|e.to_string())?),
                    "length" => Ok(Value::numeric(file.metadata().map_err(|e| e.to_string())?.len() as f64)),
                    "crc" => file_access::WriteFile::crc(file, &values),
                    "skip" => {
                        let n = file_access::WriteFile::skip_count(&values)?;
                        let end = file.metadata().map_err(|e|e.to_string())?.len();
                        let start = file.stream_position().map_err(|e|e.to_string())?;
                        let position = start.saturating_add(n).min(end);
                        file.seek(std::io::SeekFrom::Start(position))
                            .map_err(|e| e.to_string())?;
                        Ok(Value::integer(position.saturating_sub(start) as u32 as i32 as i64))
                    }
                    "Print" | "PrintS" => {
                        for value in &values {
                            let text = value.text();
                            let bytes = if utf8 {
                                std::borrow::Cow::Borrowed(text.as_bytes())
                            } else {
                                let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(&text);
                                if bad { return Err("log encoding error".into()); }
                                bytes
                            };
                            if !is_log && file.stream_position().map_err(|e| e.to_string())?
                                + bytes.len() as u64
                                > 16 * 1024 * 1024
                            {
                                return Err("log file size limit".into());
                            }
                            file.write_all(&bytes).map_err(|e| e.to_string())?;
                        }
                        file.flush().map_err(|e| e.to_string())?;
                        Ok(Value::Null)
                    }
                    _ => Err(Fault::api(7010, "")),
                }
            }
            Value::MutexMethod(m, method) => {
                if !self.mutex_handles.iter().any(|w| w.ptr_eq(&Arc::downgrade(&m))) {
                    self.mutex_handles.push(Arc::downgrade(&m));
                }
                if method == "TryLock" {
                    if values.len() > 1 {
                        return Err("TryLock expects optional milliseconds".into());
                    }
                    let ms = values
                        .first()
                        .map(Value::number)
                        .transpose()?
                        .unwrap_or(0.0);
                    if !ms.is_finite() || ms < 0.0 || ms > 30000.0 {
                        return Err("Mutex timeout must be 0..30000 ms".into());
                    }
                    return Ok(Value::Bool(
                        m
                            .acquire(Some(std::time::Duration::from_millis(ms as u64)))?,
                    ));
                }
                if !values.is_empty() {
                    return Err("Mutex method expects no arguments".into());
                }
                if method == "Lock" {
                    m.acquire(None)?;
                } else {
                    m.release()?;
                }
                Ok(Value::Null)
            }
            Value::RegistryMethod(id, method) => {
                if matches!(method.as_str(), "CreateKey" | "SetValue" | "DeleteValue" | "DeleteKey") {
                    return self.write_registry(id, &method, &values);
                }
                let reg = self
                    .registry
                    .as_ref()
                    .ok_or("RegistryRoot is not configured")?;
                let entry_value = |e: &crate::db::registry::Entry| -> Result<Value, Fault> {
                    let current = if self.settings_edit.is_some() || self.registry_overlay.is_some(){e.value.clone()}else{e.current_value(self.data_root.as_deref(), id == reg.root)?};
                    Ok(registry_host::value(e, current))
                };
                match method.as_str() {
                    "OpenKey" => {
                        let path = registry_host::string_argument(&values)?;
                        let key = path.as_deref()
                            .map(|path| reg.open_for_script(path)).transpose()
                            .map_err(|e| Fault::api(7002, e))?.flatten();
                        Ok(registry_host::Key::opened(key, path.as_deref()))
                    }
                    "EnumKey" | "EnumValue" => {
                        let Some(index) = registry_host::enumeration_index(&method, &values)? else { return Ok(Value::Null); };
                        let Ok(key) = reg.key(id) else { return Ok(Value::Null); };
                        Ok(if method == "EnumKey" {
                            key.children
                                .get(index)
                                .map(|id| registry_host::Key::value(Some(*id), false))
                                .unwrap_or(Value::Null)
                        } else {
                            key.values
                                .get(index)
                                .map(entry_value)
                                .transpose()?
                                .unwrap_or(Value::Null)
                        })
                    }
                    "QueryValue" => {
                        let Some(name) = registry_host::string_argument(&values)?.filter(|s| !s.is_empty()) else { return Ok(Value::Null); };
                        Ok(reg
                            .query(id, &name)?
                            .map(|e| { let mut e=e.clone(); e.name=name.into(); entry_value(&e) })
                            .transpose()?
                            .unwrap_or(Value::Null))
                    }
                    _ => Err(format!("RegistryRoot.{method} is not implemented").into()),
                }
            }
            Value::FileMethod(file, method) => {
                match method.as_str() {
                    "toString" => return Ok(Value::String(file.name.clone().into())),
                    "isDirectory" => return Ok(Value::Bool(file.is_directory())),
                    "close" if values.is_empty() => {
                        file.close()?;
                        return Ok(Value::Null);
                    }
                    "Flush" | "commit" => return Ok(Value::Bool(!file.is_directory() && file.is_open()?)),
                    "length" | "lastModified" if file.is_directory() => return Ok(Value::Null),
                    "length" | "lastModified" | "list" if !file.is_open()? => {
                        return Err(Fault::api(7002, "File closed"));
                    }
                    _ => {}
                }
                if let Some(v)=self.codec_stream(&file,&method,&values)? {return Ok(v);}
                let path = &file.path;
                let mounted = self.package_import.as_ref().and_then(|z| z.directory(path));
                let meta = std::fs::metadata(mounted.unwrap_or(path))
                    .map_err(|e| Fault::Script(Value::String(e.to_string().into())))?;
                match method.as_str() {
                    "lastModified" => file_access::WriteFile::last_modified(&meta),
                    "copyTo" | "read" | "readBytes" | "readByte" | "readLine" | "readLineUtf8" | "reset" | "skip" | "crc" => {
                        if method == "copyTo" {
                            if let [Value::LogFile(dest)] = values.as_slice() {
                                if let Some(pending) = &dest.publication {
                                    let target = pending.borrow_mut().take().ok_or("file closed")?;
                                    return self.publish_exchange_file(&file, &target, &meta);
                                }
                            }
                        }
                        if let Some(value) = file.read_bounded(&meta, &method, &values)? {
                            return Ok(value);
                        }
                        let stream = file.input(&meta)?;
                        if method == "copyTo" {
                            return self.copy_stream(&stream, &values, true);
                        }
                        let input = Value::ReadStream(stream);
                        let f = self.member_for_call(input.clone(), method.clone())?;
                        self.call_host(f, values.clone(), Some(input), format!("File.{method}"))
                    }
                    "list" => {
                        if values.len() > 3 {
                            return Err("File.list expects [mask[, mode[, flag]]]".into());
                        }
                        let mask = match values.first() {
                            None | Some(Value::Null) => "*.*".into(),
                            Some(Value::String(s)) => s.clone(),
                            _ => return Err("File.list mask must be a string".into()),
                        };
                        let mode = values.get(1).map(Value::number).transpose()?.unwrap_or(3.0);
                        if !mode.is_finite() || mode < 0.0 || mode.fract() != 0.0 || mode > 3.0 {
                            return Err("File.list mode must be 0..3".into());
                        }
                        if values.get(2).is_some_and(|v| !matches!(v, Value::Bool(_))) {
                            return Err("File.list third argument must be Boolean".into());
                        }
                        if !meta.is_dir() {
                            return Ok(Value::Null);
                        }
                        let entries = if let Some(zip) = self.package_import.as_ref().filter(|_| mounted.is_some()) {
                            zip.list(&mask.borrow(), mode as u32)?
                        } else {
                            super::file_list::list(path, &mask.borrow(), mode as u32).map_err(
                                |e| match e {
                                    super::file_list::Error::Io(s) => Fault::Script(Value::String(s.into())),
                                    super::file_list::Error::Limit(s) => Fault::Host(s),
                                },
                            )?
                        };
                        let mut items = HashMap::new();
                        items.insert("length".into(), Value::numeric(entries.len() as f64));
                        items.insert("\0dir_list".into(), Value::Bool(true));
                        for (i, e) in entries.into_iter().enumerate() {
                            items.insert(i.to_string(), Value::DirStat(e));
                        }
                        Ok(Value::Array(Rc::new(RefCell::new(items))))
                    }
                    "length" if meta.is_file() => Ok(Value::numeric(meta.len() as f64)),
                    "length" => Ok(Value::Null),
                    _ => Err(Fault::api(7010, "")),
                }
            }
            Value::PathMethod(path, method) => {
                // Conversion may read the same FilePath (ChangeName(p)), so
                // perform it before taking the receiver's non-reentrant lock.
                let name = if method == "ChangeName" {
                    Some(super::path::file_path_value(&string_methods::argument(values.first())?))
                } else { None };
                if method == "MakeFullKodeksPath"
                    && values.first().is_some_and(|v| !matches!(v, Value::Bool(_))) {
                    return Err(Fault::api(7002, "Type mismatch"));
                }
                let mut path = path.borrow_mut();
                match method.as_str() {
                    "GetTempDirectory" => {
                        *path = super::path::temporary_path(&path, &self.script_temp_directory()?.to_string_lossy());
                        Ok(Value::String(super::path::file_path_text(&path).into()))
                    }
                    "MakeFullKodeksPath" => {
                        let root = self.data_root.as_ref().ok_or("FilePath requires data root")?;
                        *path = super::path::make_full(&path, root);
                        Ok(Value::Null)
                    }
                    "IsWildcard" => {
                        Ok(Value::Bool(path.contains('*') || path.contains('?')))
                    }
                    "toString" => Ok(Value::String(super::path::file_path_text(&path).into())),
                    "GetPath" | "GetName" => {
                        let split = path.rfind('/');
                        let value = if method == "GetPath" {
                            split.map(|n| path[..=n].to_string()).unwrap_or_default()
                        } else {
                            split
                                .map(|n| path[n + 1..].to_string())
                                .unwrap_or_else(|| path.clone())
                        };
                        Ok(Value::String(super::path::file_path_text(&value).into()))
                    }
                    "AddLastSlash" => {
                        if !path.is_empty() && !path.ends_with('/') {
                            path.push('/');
                        }
                        Ok(Value::Null)
                    }
                    "ChangeName" => {
                        let prefix = path.rfind('/').map(|n| n + 1).unwrap_or(0);
                        path.truncate(prefix);
                        path.push_str(name.as_deref().expect("converted FilePath name"));
                        Ok(Value::Null)
                    }
                    _ => Err(Fault::api(7010, "Unknown method")),
                }
            }
            Value::DatabaseMethod(db, method) => {
                let scope = Self::db_scope(&db)?;
                if matches!(method.as_str(), "Lock" | "Unlock") {
                    self.dbhost.as_ref().ok_or("Missing database")?.borrow_mut()
                        .set_write_batch(scope, method == "Lock")?;
                    return Ok(Value::Null);
                }
                if method == "NumberOfVolums" {
                    let n = self.dbhost.as_ref().ok_or("Missing database")?.borrow().volumes(scope)?.len();
                    return Ok(Value::integer(n as i64));
                }
                if method == "FindAllValuesByAttribute" {
                    return self.list_attribute_values(scope, &values);
                }
                if method == "Reindex" {
                    if values.len() > 1 {
                        return Err("DataBase.Reindex expects an optional volume path".into());
                    }
                    let path = values.first().map(Value::text).unwrap_or_default();
                    let host = self.dbhost.as_ref().ok_or("DataBase.Reindex requires database host")?;
                    if path.trim().is_empty() || path.trim() == "." {
                        let ids = host.borrow().volumes(scope)?.into_iter().map(|v| v.id).collect::<Vec<_>>();
                        for id in ids { host.borrow_mut().reindex(scope, id).map_err(Fault::Host)?; }
                    } else {
                        host.borrow_mut().reindex_path(scope, &path).map_err(Fault::Host)?;
                    }
                    return Ok(Value::Null);
                }
                if method == "Remove" {
                    let [Value::Volume(owner, id)] = values.as_slice() else {
                        return Err(Fault::Script(Value::String(
                            "DataBase.Remove expects a Volume".into(),
                        )));
                    };
                    // Remove detaches the same physical volume from the
                    // receiving database only. A repeat still advances Version.
                    let mut host = self.dbhost.as_ref().ok_or("Remove requires DataBase host")?.borrow_mut();
                    let mounted = host.volumes(scope)?.into_iter().find(|v| {
                        (*owner == scope && v.id == id.id) || v.name == id.name
                    });
                    host.remove(scope, mounted.map(|v| v.id))
                        .map_err(|s| Fault::Script(Value::String(s.into())))?;
                    return Ok(Value::Null);
                }
                if method == "Create" {
                    if values.len() != 2 {
                        return Err("DataBase.Create expects a destination and a template Volume".into());
                    }
                    let path = match &values[0] {
                        Value::String(_) | Value::FilePath(_) => values[0].text(),
                        _ => return Err(Fault::api(672, "File not found")),
                    };
                    let Value::Volume(owner, template) = &values[1] else {
                        return Err(Fault::Script(Value::String(
                            "DataBase.Create expects a template Volume".into(),
                        )));
                    };
                    let map_err = |e| match e {
                        OpenError::Api(code, s) => Fault::api(code, s),
                        OpenError::Io(s) | OpenError::Schema(s) => Fault::Script(Value::String(s.into())),
                        OpenError::Unsupported(s) => Fault::Host(s),
                    };
                    let v = self
                        .dbhost
                        .as_ref()
                        .ok_or("DataBase.Create requires database host")?
                        .borrow_mut()
                        .create_from_template(scope, &path, *owner, template.id)
                        .map_err(map_err)?;
                    return Ok(Value::Volume(scope, v));
                }
                if method != "Open" && method != "OpenExclusive" {
                    return Err(format!("DataBase.{method} is not implemented").into());
                }
                if values.is_empty() || values.len() > 5 {
                    return Err("Base.Open expects a path and up to four Boolean flags".into());
                }
                if !matches!(values[0], Value::String(_) | Value::FilePath(_) | Value::Volume(_, _)) {
                    return Err(Fault::api(672, "File not found"));
                }
                let path = values[0].text();
                let mut flags = values[1..]
                    .iter()
                    .map(|v| match v {
                        Value::Bool(b) => Ok(*b),
                        _ => Err(Fault::api(7002, "Base.Open flags must be Boolean")),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if method == "OpenExclusive" {
                    if values.len() != 1 {
                        return Err("DataBase.OpenExclusive expects only a path".into());
                    }
                    flags.clear();
                    flags.push(true);
                }
                let map_err = |e| match e {
                    OpenError::Api(code, s) => Fault::api(code, s),
                    OpenError::Io(s) | OpenError::Schema(s) => Fault::Script(Value::String(s.into())),
                    OpenError::Unsupported(s) => Fault::Host(s),
                };
                if let Some(host) = &self.dbhost {
                    let v = host
                        .borrow_mut()
                        .open_script(scope, &path, &flags)
                        .map_err(map_err)?;
                    return Ok(Value::Volume(scope, v.clone()));
                }
                if scope != 0 {
                    return Err("independent DataBase host not configured".into());
                }
                let schema = self
                    .opener
                    .as_ref()
                    .ok_or("Base.Open requires volume context")?(
                    &path, &flags
                )
                .map_err(map_err)?;
                Ok(Self::database(Some(Arc::new(schema)), scope))
            }
            Value::Native(method) if method == "volume.TestIndexes" || method == "volume.Reindex" => {
                let Some(Value::Volume(scope, volume)) = receiver else {
                    return Err(Fault::api(7010, "Volume method requires a Volume receiver"));
                };
                if method == "volume.TestIndexes" {
                    let errors = self.dbhost.as_ref().ok_or("Volume host not configured")?
                        .borrow().test_indexes(scope, volume.id).map_err(Fault::Host)?;
                    if errors.is_empty() { return Ok(Value::Null); }
                    return Ok(array(errors.into_iter().map(|(area, attr)| array([
                        Value::integer(i64::from(area)), Value::integer(i64::from(attr))
                    ]))));
                }
                let callback = match values.first() {
                    None | Some(Value::Null) => None,
                    Some(Value::Function(f)) => Some(f.clone()),
                    Some(_) => return Err("Volume.Reindex callback must be a function".into()),
                };
                let mut events = Vec::new();
                {
                    self.dbhost.as_ref().ok_or("Volume host not configured")?
                        .borrow_mut()
                        .reindex_with_progress(scope, volume.id, &mut |step, done, all| {
                            events.push((step, done, all));
                        })
                        .map_err(Fault::Host)?;
                }
                if let Some(callback) = callback {
                    for (step, done, all) in events {
                        self.invoke_values(
                            callback.clone(),
                            &[
                                Value::integer(i64::from(step)),
                                Value::integer(done as i64),
                                Value::integer(all as i64),
                            ],
                            None,
                            "Volume.Reindex.progress".into(),
                        )?;
                    }
                }
                Ok(Value::Null)
            }
            Value::ArrayMethod(o, name) if name == "search" => self.array_search(o, &values),
            Value::ArrayMethod(o, name) if matches!(name.as_str(), "splice" | "slice" | "shift" | "reverse" | "Delete") => self.array_mutation(o, &name, &values),
            Value::ArrayMethod(o, name) if name == "concat" => self.array_concat(o, &values),
            Value::ArrayMethod(o, name) if name == "sort" => self.array_sort(o, &values),
            Value::ArrayMethod(o, name) if name == "join" => self.array_join(o, &values),
            Value::ArrayMethod(_, name) if name == "toString" => Ok(Value::Null),
            Value::ArrayMethod(o, name) => {
                let mut map = o.borrow_mut();
                let len = map.get("length").unwrap().number()? as usize;
                match name.as_str() {
                    "unshift" => {
                        let count = values.len();
                        let next = len.checked_add(count)
                            .filter(|n| *n <= u32::MAX as usize)
                            .ok_or("KS array index overflow")?;
                        if count != 0 {
                            map.try_reserve(count)
                                .map_err(|e| format!("Array.unshift allocation: {e}"))?;
                            // Move only present indices, preserving holes and
                            // avoiding a scan of a potentially sparse length.
                            let mut indices = map.keys()
                                .filter_map(|key| array_index(key, len))
                                .collect::<Vec<_>>();
                            indices.sort_unstable_by(|a, b| b.cmp(a));
                            self.numeric_arrays.invalidate(&o);
                            for index in indices {
                                self.tick()?;
                                let value = map.remove(&index.to_string()).unwrap();
                                map.insert((index + count).to_string(), value);
                            }
                            // Native KS prepends arguments successively:
                            // [3,4].unshift(1,2) produces [2,1,3,4].
                            for (index, value) in values.iter().rev().cloned().enumerate() {
                                map.insert(index.to_string(), value);
                            }
                            map.insert("length".into(), Value::numeric(next as f64));
                        }
                        Ok(Value::numeric(next as f64))
                    }
                    "push" => {
                        let next = len
                            .checked_add(values.len())
                            .filter(|n| *n <= u32::MAX as usize)
                            .ok_or("KS array index overflow")?;
                        map.try_reserve(values.len())
                            .map_err(|e| format!("Array.push allocation: {e}"))?;
                        self.numeric_arrays.append(&o, len, &values);
                        for (i, v) in values.iter().cloned().enumerate() {
                            map.insert((len + i).to_string(), v);
                        }
                        map.insert("length".into(), Value::numeric(next as f64));
                        Ok(Value::numeric(next as f64))
                    }
                    "pop" => {
                        self.numeric_arrays.invalidate(&o);
                        if len == 0 {
                            return Ok(Value::Null);
                        }
                        let v = map.remove(&(len - 1).to_string()).unwrap_or(Value::Null);
                        map.insert("length".into(), Value::numeric((len - 1) as f64));
                        Ok(v)
                    }
                    _ => Err(Fault::api(7010, "Unknown method")),
                }
            }
            Value::StringMethod(receiver, name) => {
                let s = receiver.to_string();
                let num = |i: usize, default: usize| -> Result<usize, Fault> {
                    values.get(i).map(boxed_scalar::host_integer).transpose()
                        .map_err(|_| Fault::api(7002, ""))
                        .map(|n| n.map_or(default, |n| n as u32 as usize))
                };
                match name.as_str() {
                    "toString" => Ok(Value::String(s.into())),
                    "translate" => self.string_translate(&s, &values),
                    "arg" => self.string_arg(&s, &values),
                    "replace" => self.string_replace(&s, &values),
                    "match" => self.string_match(&s, &values),
                    "split" => self.string_split(&s, &values),
                    "charCodeAt" => {
                        let Some(ch) = s.chars().nth(num(0, 0)?) else { return Ok(Value::Null) };
                        if ch.is_ascii() { return Ok(Value::integer(ch as i64)); }
                        let mut buf = [0; 4];
                        let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(ch.encode_utf8(&mut buf));
                        if bad { return Ok(Value::Null); }
                        Ok(Value::integer(i64::from(bytes[0])))
                    }
                    "charAt" => Ok(Value::String(
                        s.chars()
                            .nth(num(0, 0)?)
                            .map(|ch| ch.to_string())
                            .unwrap_or_default().into(),
                    )),
                    "substring" => {
                        // KS uses integer DWORD positions, not JavaScript's
                        // clamped/sorted indices. Negative values wrap, and an
                        // end before the start produces an empty string.
                        let len = if s.is_ascii() { s.len() } else { s.chars().count() };
                        let a = num(0, 0)?.min(len);
                        let b = num(1, len)?.min(len).max(a);
                        let text = if s.is_ascii() { &s[a..b] } else {
                            let start = s.char_indices().nth(a).map_or(s.len(), |(i, _)| i);
                            let end = s.char_indices().nth(b).map_or(s.len(), |(i, _)| i);
                            &s[start..end]
                        };
                        Ok(Value::String(text.into()))
                    }
                    "substr" => {
                        // KS `substr` uses a start position and a character
                        // length.  It is distinct from `substring`, whose
                        // second argument is an end position.
                        let len = s.chars().count();
                        let start = num(0, 0)?.min(len);
                        let count = num(1, len.saturating_sub(start))?;
                        let end = start.saturating_add(count).min(len);
                        let text = if s.is_ascii() {
                            let a = start.min(s.len());
                            let b = end.min(s.len());
                            &s[a..b]
                        } else {
                            let a = s.char_indices().nth(start).map_or(s.len(), |(i, _)| i);
                            let b = s.char_indices().nth(end).map_or(s.len(), |(i, _)| i);
                            &s[a..b]
                        };
                        Ok(Value::String(text.into()))
                    }
                    "startsWith" => {
                        let needle = string_methods::string_arg_text(values.first())?;
                        let position = num(1, 0)?.min(s.chars().count());
                        let start = s.char_indices().nth(position).map_or(s.len(), |(i, _)| i);
                        Ok(Value::Bool(s[start..].starts_with(needle.as_ref())))
                    }
                    // KS isDigit examines the leading byte, not the whole string.
                    "isDigit" => Ok(Value::Bool(s.as_bytes().first().is_some_and(u8::is_ascii_digit))),
                    // KS tests the first CP1251 character. The native set
                    // includes № and both path separators but excludes µ.
                    "isChar" => Ok(Value::Bool(s.chars().next().is_some_and(|c|
                        matches!(c, '/' | '\\' | '№') || (c != 'µ' && c.is_alphanumeric())))),
                    "trim" => Ok(Value::String(s.trim_matches([' ', '\t', '\r', '\n', '\u{a0}']).into())),
                    "toLowerCase" => Ok(Value::String(s.to_lowercase().into())),
                    "toUpperCase" => Ok(Value::String(string_methods::uppercase(&s).into())),
                    "localeCompare" => {
                        let other = string_methods::string_arg_text(values.first())?;
                        Ok(Value::numeric(match comparison::cmp(&s, &other) {
                            std::cmp::Ordering::Less => -1.0,
                            std::cmp::Ordering::Equal => 0.0,
                            std::cmp::Ordering::Greater => 1.0,
                        }))
                    }
                    "indexOf" | "lastIndexOf" => {
                        let len = s.chars().count();
                        let needle = string_methods::string_arg_text(values.first())?;
                        let reverse = name == "lastIndexOf";
                        let position = num(1, if reverse { len } else { 0 })?.min(len);
                        if let Some(pat) = needle.strip_prefix('$') {
                            return self.pattern_index(&s, pat, position, reverse);
                        }
                        let offset = if reverse { 0 } else { position };
                        let limit = if reverse { position } else { len };
                        let byte_at = |n: usize| {
                            if n == 0 { 0 } else if n == len { s.len() }
                            else { s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len()) }
                        };
                        let part = &s[byte_at(offset)..byte_at(limit)];
                        let at = if needle.is_empty() {
                            if !reverse || limit == len { Some(len) } else { None }
                        } else {
                            let found = if reverse { part.rfind(needle.as_ref()) } else { part.find(needle.as_ref()) };
                            found.map(|i| offset + part[..i].chars().count())
                        };
                        Ok(Value::integer(at.map(|i| i as i64).unwrap_or(-1)))
                    }
                    _ => Err(format!("unsupported string method {name}").into()),
                }
            }
            Value::DecimalMethod(d, method) => {
                debug_assert!(matches!(method.as_str(), "toString" | "toFormattedString"));
                let text = if method == "toString" {
                    d.ks_text()
                } else {
                    // Precision, explicit plus,
                    // buffer size, and decimal point even for precision zero.
                    let places = values
                        .first()
                        .map(Value::number)
                        .transpose()?
                        .unwrap_or(2.0);
                    let size = values
                        .get(2)
                        .filter(|v| !matches!(v, Value::Null))
                        .map(Value::number)
                        .transpose()?
                        .unwrap_or(62.0);
                    let plus = values.get(1).is_some_and(Value::truth);
                    let dot = values.get(3).is_none_or(Value::truth);
                    match d {
                        decimal::LongDouble::Binary(n) => {
                            n.formatted(places as usize, plus, size as usize, dot)
                        }
                        decimal::LongDouble::Decimal(d) => {
                            if !(0.0..=28.0).contains(&places) || places.fract() != 0.0 {
                                return Err("invalid LongDouble decimal places".into());
                            }
                            let mut text = d.formatted(places as u32)?;
                            if plus && !text.starts_with('-') {
                                text.insert(0, '+');
                            }
                            if places == 0.0 && dot {
                                text.push('.');
                            }
                            if !size.is_finite() || size < 0.0 || size.fract() != 0.0
                                || text.len() > size.min(256.0) as usize
                            {
                                return Err("LongDouble output buffer too small".into());
                            }
                            text
                        }
                    }
                };
                Ok(Value::String(text.into()))
            }
            Value::ReadStreamMethod(stream, method) => {
                if matches!(method.as_str(), "skip" | "remove") && stream.borrow().sql.is_some() {
                    stream_read::integer(&values)?;
                    return Ok(if method == "skip" { Value::integer(0) } else { Value::Null });
                }
                if method == "length" {
                    let input = stream.borrow();
                    if input.closed { return Err("stream closed".into()); }
                    return Ok(Value::numeric((input.data.len() + input.encoded_extra) as f64));
                }
                if method == "read" && stream_codec::is_target(&values) {
                    return self.read_serialized_stream(&stream, &values[0]);
                }
                if method == "write" {
                    let encoding = stream_codec::TextEncoding::for_stream(&stream);
                    let bytes = stream_codec::write(self, &values, encoding)?;
                    let mut data = stream.borrow_mut();
                    if data.closed { return Err("stream closed".into()); }
                    data.insert_text(&bytes)?;
                    return Ok(Value::Null);
                }
                if method == "writeByte" {
                    let byte = stream_read::integer(&values)? as u8;
                    let mut data = stream.borrow_mut();
                    if data.closed { return Err("stream closed".into()); }
                    data.insert_text(&[byte])?;
                    return Ok(Value::Bool(true));
                }
                if method=="close" && {let data=stream.borrow();data.native_memory || data.virtual_text} {return Err(Fault::api(7010,"Object doesn't have '' method"));}
                if matches!(method.as_str(), "Print" | "PrintS") {
                    let encoding = stream_codec::TextEncoding::for_stream(&stream);
                    let bytes=values.iter().map(|value| {
                        let text = value.text();
                        let text = text.split('\0').next().unwrap_or("");
                        let (bytes,_,bad)=encoding_rs::WINDOWS_1251.encode(text);
                        if bad {return Err(Fault::from("stream encoding"));}
                        let mut bytes = bytes.into_owned();
                        encoding.apply(&mut bytes);
                        Ok(bytes)
                    }).collect::<Result<Vec<_>,Fault>>()?;
                    let mut s=stream.borrow_mut();
                    if s.closed {return Err("stream closed".into());}
                    for bytes in bytes {s.insert_text(&bytes)?;}
                    return Ok(Value::Null);
                }
                if method == "copyTo" {
                    return self.copy_stream(&stream, &values, false);
                }
                if method == "readByte" {
                    let mut s = stream.borrow_mut();
                    if s.closed {
                        return Err("stream closed".into());
                    }
                    let b = s.data.get(s.position).copied();
                    s.copied_write_end = None;
                    if b.is_some() {
                        s.position += 1;
                    }
                    return Ok(b.map_or(Value::Null, |b| Value::integer(i64::from(b))));
                }
                let mut s = stream.borrow_mut();
                if s.closed {
                    return Err("stream closed".into());
                }
                match method.as_str() {
                    "toString" if s.virtual_text || s.sql.is_some() => Ok(Value::Null),
                    "Flush" => Ok(Value::Null),
                    "remove" | "Erase" => {
                        if !(s.virtual_text || (s.native_memory && method == "remove")) {
                            return Err(Fault::api(7010, ""));
                        }
                        if method == "Erase" {
                            s.changed |= !s.data.is_empty();
                            s.data.clear();
                            s.position = 0;
                            s.encoded_extra = 0;
                        } else {
                            let start = s.position;
                            let count = (stream_read::integer(&values)? as u32 as usize).min(s.data.len() - start);
                            s.changed |= count != 0;
                            s.data.drain(start..start + count);
                        }
                        s.copied_write_end = None;
                        Ok(Value::Null)
                    }
                    "skip" | "crc" => {
                        let count = stream_read::integer(&values)? as u32 as usize;
                        let skipped = count.min(s.data.len() - s.position);
                        let result = if method == "crc" {
                            let mut crc = 0;
                            for chunk in s.data[s.position..s.position + skipped].chunks(65536) {
                                crate::execution::check()?;
                                crc = crate::db::writer::update_crc16(crc, chunk);
                            }
                            i64::from(crc)
                        } else {
                            skipped as i64
                        };
                        s.position += skipped;
                        s.copied_write_end = None;
                        Ok(Value::integer(result))
                    }
                    "readLine" | "readLineUtf8" => {
                        let utf8 = method == "readLineUtf8";
                        let limit = if utf8 { 0 } else { stream_read::line_limit(&values)? };
                        stream_read::line(&mut s, limit, utf8)
                    }
                    "read" | "readBytes" => {
                        let count = stream_read::byte_count(&values)?;
                        let end = s.position + count.min(s.data.len() - s.position);
                        let value = stream_read::text(&s.data[s.position..end], &s.charset)?;
                        s.position = end;
                        s.copied_write_end = None;
                        Ok(value)
                    }
                    "reset" => {
                        s.position = 0;
                        s.copied_write_end = None;
                        Ok(Value::Bool(true))
                    }
                    "close" if values.is_empty() => {
                        s.closed = true;
                        s.copied_write_end = None;
                        if stream.text_cursor.is_none() {
                            s.data.clear();
                            s.encoded_extra = 0;
                        }
                        Ok(Value::Null)
                    }
                    _ => Err("unsupported input stream method/arguments".into()),
                }
            }
            Value::StreamMethod(t, method) => {
                let mut t = t.borrow_mut();
                if method.starts_with("rich.") {
                    let mut text = values.iter().map(Value::text).collect::<String>();
                    if method == "rich.Print" && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    if t.len() + text.len() > 2 * 1024 * 1024 {
                        return Err("rich text size limit".into());
                    }
                    t.insert_str(0, &text);
                    return Ok(Value::Null);
                }
                for v in &values {
                    let s = v.text();
                    if t.len() + s.len() + 1 > 2 * 1024 * 1024 {
                        return Err("temporary script size limit".into());
                    }
                    t.push_str(&s);
                }
                if method == "Print" {
                    t.push('\n');
                }
                Ok(Value::Null)
            }
            Value::FieldMethod(t) => {
                if !values.is_empty() {
                    return Err("InsertText requires no arguments".into());
                }
                Ok(Value::Object(Rc::new(RefCell::new(HashMap::from([(
                    "Text".into(),
                    Value::TextStream(t),
                )])))))
            }
            Value::TempMethod(d, method) => {
                if d.borrow().properties.borrow().contains_key("\0report") {
                    return self.report_document_call(d, &method, &values);
                }
                if values.is_empty() || values.len() > if method == "Execute" { 2 } else { 1 } {
                    return Err("temporary document method arguments".into());
                }
                let key = values[0].text();
                if method == "Attr" {
                    // A detached/empty document has no field. Attribute lookup
                    // must never fall through to Execute of a temporary script.
                    return Ok(d.borrow().fields.get(&key).cloned()
                        .map(Value::TextField).unwrap_or(Value::Null));
                }
                if method == "NewField" {
                    let props = d.borrow().properties.clone();
                    let (base, area) = {
                        let p = props.borrow();
                        (
                            p.get("Base").cloned().unwrap_or(Value::Null),
                            p.get("Area").cloned().unwrap_or(Value::Null),
                        )
                    };
                    let structure = self.member(base, "Struct".into())?;
                    let area = self.member(structure, area.text())?;
                    let field = self.member(area, key.clone())?;
                    if !matches!(self.member(field,"Type".into())?,Value::Number(n) if n==4.0) {
                        return Err("temporary document requires a declared text field".into());
                    }
                    let mut doc = d.borrow_mut();
                    if doc.fields.len() >= 1000 {
                        return Err("temporary document field limit".into());
                    }
                    let text = Arc::new(super::shared_cell::Cell::new(String::new()));
                    doc.fields.insert(key, text.clone());
                    return Ok(Value::TextField(text));
                }
                if method == "Execute" {
                    let code = d.borrow().compiled.get(&key).cloned();
                    return self.execute_memory_program(code, values.get(1).cloned().unwrap_or(Value::TempDocument(d)));
                }
                d.borrow_mut().compiled.remove(&key);
                let text = d
                    .borrow()
                    .fields
                    .get(&key)
                    .cloned()
                    .ok_or("temporary field missing")?;
                let source = text.borrow().clone();
                if method == "Compile" {
                    let code = crate::ks::compiler::compile(&source).map_err(|e| Fault::api(7005, e))?;
                    d.borrow_mut().compiled.insert(key, code);
                    Ok(Value::Null)
                } else {
                    Err("unsupported temporary document method".into())
                }
            }
            Value::DateMethod(d, method) => {
                if method == "UTC" {
                    if values.len() < 3 { return Err(Fault::api(7020, "")); }
                    let parts = values.iter().take(7).map(|v| match v {
                        Value::Number(Number::Integer(n)) => Ok(*n as i64),
                        _ => Err(Fault::api(7002, "")),
                    }).collect::<Result<Vec<_>, _>>()?;
                    return super::date::Date::utc(&parts).map(Value::real)
                        .map_err(|component| Fault::api(786, component));
                }
                if method == "parse" {
                    let text = string_methods::argument(values.first())?;
                    let date = super::date::Date::from_script_text(&text)
                        .map_err(|code| Fault::api(code, text.to_string()))?;
                    return Ok(Value::real(date.millis));
                }
                // Invalid stored dates are handled by the caller's KS catch
                // (not an uncatchable host fault that aborts the entire form).
                if !matches!(method.as_str(), "getTime" | "valueOf" | "setTime" | "getTimezoneOffset")
                    && !method.starts_with("getUTC")
                    && !matches!(method.as_str(), "toUTCString" | "toGMTString")
                    && !d.borrow().valid_calendar() {
                    return Err(Fault::api(786, ""));
                }
                if method == "toString" {
                    let date = d.borrow();
                    date.get("getFullYear")?;
                    Ok(Value::String(date.local_text().into()))
                } else if method == "toLocaleString" {
                    Ok(Value::String(d.borrow().locale_text().into()))
                } else if method == "toGMTString" || method == "toUTCString" {
                    let date = d.borrow();
                    let text = if method == "toUTCString" { date.utc_string() } else { date.gmt_string() }
                        .map_err(|e| Fault::api(786, e))?;
                    Ok(Value::String(text.into()))
                } else if method.starts_with("set") {
                    let component = method.strip_prefix("setUTC")
                        .or_else(|| method.strip_prefix("set"));
                    if !matches!(component, Some("Time" | "FullYear" | "Month" | "Date"
                        | "Hours" | "Minutes" | "Seconds" | "Milliseconds")) {
                        return Err(format!("Date.{method} not implemented").into());
                    }
                    // Calendar setters require integer KS values; setTime
                    // accepts either numeric type. Check every used argument
                    // before mutating the date, and ignore evaluated extras.
                    let maximum = match component {
                        Some("FullYear" | "Minutes") => 3,
                        Some("Month" | "Seconds") => 2,
                        Some("Hours") => 4,
                        _ => 1,
                    };
                    if values.is_empty() { return Err(Fault::api(7002, "")); }
                    let nums = values
                        .iter()
                        .take(maximum)
                        .map(|v| match v {
                            Value::Number(Number::Integer(n)) => Ok(*n as f64),
                            Value::Number(Number::Real(n)) if component == Some("Time") => Ok(*n),
                            _ => Err(Fault::api(7002, "")),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    d.borrow_mut().set(&method, &nums)
                        .map_err(|e| Fault::api(786, e))?;
                    Ok(if method.starts_with("setUTC") { Value::integer(0) } else { Value::Date(d) })
                } else {
                    // Kodweb evaluates, then ignores extra getter arguments.
                    let n = d.borrow().get(&method).map_err(|e| {
                        if e.starts_with("Date calendar ") { Fault::api(786, e) } else { e.into() }
                    })?;
                    Ok(if method == "getTime" {
                        Value::real(n)
                    } else { Value::numeric(n) })
                }
            }
            Value::DocumentMethod(oid, scope, method, props) => {
                if method == "Attr" && values.len() == 3 {
                    if let Some(tab) = form_doc::generated_tab(&props, &values) {
                        return self.tab_field(&tab);
                    }
                }
                if !matches!(method.as_str(), "Delete" | "SaveTo" | "TextLength") &&
                    (props.borrow().contains_key("\0read_draft") || matches!(method.as_str(),
                        "Lock" | "Unlock" | "Write" | "NewField" | "DeleteField" | "Compile" | "TestRead")) {
                    let draft = self.stored_draft(oid, scope, props)?;
                    return self.edit_call(draft, &method, &values);
                }
                if method == "SaveTo" {
                    let draft = props.borrow().get("\0read_draft").cloned();
                    if let Some(Value::EditDocument(d)) = draft {
                        return self.save_kod_document(oid, &d.borrow().record(), &values);
                    }
                    let record = self.handle_record(oid, scope, &props)?;
                    if record.fields.iter().any(|f| matches!(f.wire_type, 4 | 14)) {
                        if let Some(host) = self.dbhost.as_ref() {
                            if let Some(payload) = host.borrow().encoded_record(scope, oid, &record)? {
                                return self.save_kod_frame(oid, &payload, &values);
                            }
                        }
                    }
                    return self.save_kod_document(oid, &record, &values);
                }
                if method == "Delete" {
                    if let Some(zip) = &self.package_import {
                        zip.ensure_replacement(scope, oid)?;
                    }
                    if self.kod_snapshot_loaded && !crate::db::writer::cascade::active() {
                        return Err("KOD replacement requires a request transaction".into());
                    }
                    if !self.document_write_allowed {
                        return Err(
                            "Document deletion requires an authenticated editing request".into(),
                        );
                    }
                    if values.len() > 2 {
                        return Err(
                            "Document.Delete expects optional marker flag and volume array".into(),
                        );
                    }
                    if self.document_locked_by_other((scope, oid), None) {
                        return Err("Cannot delete a locked document".into());
                    }
                    if let Some(volumes) = values.get(1) {
                        let Value::Array(volumes) = volumes else {
                            return Err("Document.Delete requires a volume array".into());
                        };
                        let volumes = volumes.borrow();
                        let count = volumes
                            .get("length")
                            .ok_or("Volume array length missing")?
                            .number()? as usize;
                        if count == 0 {
                            return Err("Document.Delete volume array is empty".into());
                        }
                        let ids = (0..count)
                            .map(|i| match volumes.get(&i.to_string()) {
                                Some(Value::Volume(owner, v)) if *owner == scope => Ok(v.id),
                                _ => Err("Volume belongs to another DataBase or is invalid"),
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        for id in ids {
                            use super::database::DeleteError;
                            self.dbhost
                                .as_ref()
                                .ok_or("Document writer missing")?
                                .borrow_mut()
                                .delete_document_from_volume(scope, oid, values[0].truth(), id)
                                .map_err(|e| match e {
                                    DeleteError::Failed(message) => Fault::Host(message),
                                    e => Fault::Script(Value::Object(Rc::new(RefCell::new(
                                        HashMap::from([
                                            (
                                                "Code".into(),
                                                Value::numeric(
                                                    if matches!(e, DeleteError::Missing) {
                                                        695.0
                                                    } else {
                                                        785.0
                                                    },
                                                ),
                                            ),
                                            (
                                                "errText".into(),
                                                Value::String(
                                                    if matches!(e, DeleteError::Missing) {
                                                        "Object absent from selected volume"
                                                    } else {
                                                        "Selected volume is read-only"
                                                    }
                                                    .into(),
                                                ),
                                            ),
                                        ]),
                                    )))),
                                })?;
                        }
                        return Ok(Value::Bool(true));
                    }
                    let record = self.read_document(oid, scope)?;
                    self.dbhost
                        .as_ref()
                        .ok_or("Document writer missing")?
                        .borrow_mut()
                        .delete_document(
                            scope,
                            oid,
                            values.first().is_some_and(Value::truth),
                            &record,
                        )?;
                    return Ok(Value::Bool(true));
                }
                if method == "TextLength" {
                    let draft = props.borrow().get("\0read_draft").cloned();
                    let record = if let Some(Value::EditDocument(d)) = draft {
                        d.borrow().record()
                    } else { self.handle_record(oid, scope, &props)?.as_ref().clone() };
                    return Self::record_text_length(&record);
                }
                if method == "Attr" {
                    let field = self.record_attr(oid, scope, &values, Self::document_image(&props))?;
                    return Ok(self.field_of_handle(props, field));
                }
                if method == "Next" {
                    return self.document_next(oid, scope, &props, &values);
                }
                if method != "Execute" || !(1..=2).contains(&values.len()) {
                    return Err("expected Document.Execute(attribute[, context])".into());
                }
                let attr = match &values[0] {
                    Value::String(name) => {
                        if let Some(host) = &self.dbhost {
                            host.borrow().attribute(scope, oid, &name.borrow())? as f64
                        } else {
                            self.attribute
                                .as_ref()
                                .ok_or("named Execute requires schema resolver")?(
                                oid, &name.borrow()
                            )? as f64
                        }
                    }
                    v => v.number()?,
                };
                if !attr.is_finite() || attr < 0.0 || attr > 65535.0 || attr.fract() != 0.0 {
                    return Err("invalid Execute attribute".into());
                }
                self.execute_document(oid, scope, attr as u16, Some(values.get(1).cloned().unwrap_or(Value::Document(oid, scope, props))))
            }
            Value::HostMethod(host, method) => {
                self.import_sql_scope(&host)?;
                if matches!(host, super::host::Handle::Rows(_)) {
                    use super::host::Arg;
                    // Keep the argument's KS type until method dispatch. In
                    // particular, a Real 2.0 is not an Integer column number.
                    if method == "_searchByPrefix" {
                        let text = values.first().map(Value::text).unwrap_or_default();
                        return self.sql_call(&host, &method, &[Arg::String(&text)]);
                    }
                    if method == "_isExistOID" {
                        let id = match values.first() {
                            Some(Value::Number(Number::Integer(n))) => *n as i32,
                            Some(Value::Scalar(s)) if matches!(**s, boxed_scalar::Scalar::Number(_)) =>
                                s.number() as i64 as i32,
                            _ => return Err(Fault::api(7002, "")),
                        };
                        return self.sql_call(&host, &method, &[Arg::Integer(id)]);
                    }
                    if super::host::row_getter(&method) || method == "absolute" {
                        if let Some(Value::Number(Number::Integer(n))) = values.first() {
                            return self.sql_call(&host, &method, &[Arg::Integer(*n as i32)]);
                        }
                        if method != "absolute" && matches!(values.first(),
                            Some(Value::String(_) | Value::Scalar(_) | Value::Date(_) | Value::Decimal(_))) {
                            let text = values[0].text();
                            return self.sql_call(&host, &method, &[Arg::String(&text)]);
                        }
                        return Err(Fault::api(7002, ""));
                    }
                    return self.sql_call(&host, &method, &[]);
                }
                use super::host::{Arg, Handle};
                // Only convert the arguments consumed by the native method.
                // Unused operands have already run, including any side effects.
                if matches!(host, Handle::Manager) && method == "getConnection" {
                    match values.first() {
                        Some(Value::Database(db)) => return self.sql_call(
                            &host, &method, &[Arg::Database(Self::db_scope(db)?)],
                        ),
                        Some(Value::String(s)) if !s.borrow().is_empty() => return Ok(Value::Null),
                        Some(Value::Number(_) | Value::Bool(_) | Value::Scalar(_) | Value::Date(_)
                            | Value::Document(..) | Value::TempDocument(_) | Value::EditDocument(_)
                            | Value::Decimal(_)) => return Ok(Value::Null),
                        _ => return self.sql_call(&host, &method, &[]),
                    }
                }
                let prepared = host.is_prepared();
                if prepared && matches!(method.as_str(),
                    "setBoolean" | "setDate" | "setString" | "setBigDecimal") {
                    let index_ok = matches!(values.first(), Some(Value::Number(Number::Integer(_))));
                    let value_ok = match (method.as_str(), values.get(1)) {
                        ("setBoolean", Some(Value::Bool(_))) | ("setDate", Some(Value::Date(_))) => true,
                        ("setString", None | Some(Value::Null | Value::String(_) | Value::Scalar(_) |
                            Value::Bool(_) | Value::Number(_) | Value::Date(_) | Value::Decimal(_))) => true,
                        ("setBigDecimal", Some(Value::Number(_) | Value::Decimal(_) | Value::Date(_) |
                            Value::String(_))) => true,
                        _ => false,
                    };
                    return if index_ok && value_ok {
                        // No indexed binding slot on these local SELECT plans.
                        Err(Fault::api(609, "Index out of range"))
                    } else { Err(Fault::api(7002, "")) };
                }
                let prepare = matches!(host, Handle::Connection(_)) && method == "prepareStatement";
                let execute = matches!(host, Handle::Statement(_)) && method == "execute";
                if !prepare && !execute { return self.sql_call(&host, &method, &[]); }
                let mut args = Vec::with_capacity(2);
                // Snapshot mutable strings before entering the SQL engine.
                let sql;
                if !prepared {
                    match values.first() {
                        Some(v @ Value::String(_)) => { sql = v.text(); args.push(Arg::String(&sql)); }
                        Some(v @ (Value::Bool(_) | Value::Number(_) | Value::Scalar(_))) if execute => {
                            sql = v.text();
                            args.push(Arg::String(&sql));
                        }
                        Some(Value::Null) | None => args.push(Arg::Null),
                        _ => args.push(Arg::Invalid),
                    }
                }
                if let Some(v) = values.get(usize::from(!prepared)) {
                    args.push(match v {
                        Value::Null => Arg::Null,
                        Value::Database(db) => Arg::Database(Self::db_scope(db)?),
                        Value::List(list) if prepare => {
                            let handle = list.share();
                            let (scope, area) = {
                                let current = handle.borrow();
                                (current.scope, current.area)
                            };
                            Arg::List(StatementList { scope, area, handle })
                        }
                        _ => Arg::Invalid,
                    });
                }
                self.sql_call(&host, &method, &args)
            }
            Value::FormTabMethod(tab) => {
                let field = self.tab_field(&tab)?;
                Ok(Value::Bool(self.form_field_is_empty(&field)?))
            }
            Value::RichMethod(field, method) => {
                if matches!(method.as_str(),"InsertText"|"InsertTable"|"Insert"|"TextLength") {
                    return self.report_collection_call(&method,Value::RichField(field),&values);
                }
                if method == "MarkContext" {
                    if values.is_empty() || values.len() > 3 {
                        return Err("MarkContext expects text[, positions, advanced]".into());
                    }
                    let key = Rc::as_ptr(&field) as usize;
                    self.rich_context_marks.remove(&key);
                    let Some(pattern) =
                        context_mark::pattern_at(&values[0].text(), self.data_root.as_deref())?
                    else {
                        return Ok(Value::Bool(false));
                    };
                    if values
                        .get(1)
                        .is_some_and(|v| !matches!(v, Value::Null) && !v.text().trim().is_empty())
                    {
                        return Err("context position highlighting is not implemented".into());
                    }
                    let html = self.rich_html(&Value::RichField(field.clone()))?;
                    let (_, count) = context_mark::highlight(&html, &pattern)?;
                    if count > 0 {
                        self.rich_context_marks.insert(key, (field, pattern));
                    }
                    return Ok(Value::Bool(count > 0));
                }
                if !values.is_empty() {
                    return Err("rich field insertion expects no arguments".into());
                }
                let mut m = HashMap::new();
                if method == "InsertList" {
                    m.insert("\0typename".into(), Value::String("ListObject".into()));
                    m.insert("Type".into(), Value::integer(3));
                    m.insert("SetContextString".into(), Value::Native("formList.SetContextString".into()));
                    m.insert("SetWhereObj".into(), Value::Native("formList.SetWhereObj".into()));
                }
                if method == "InsertText" {
                    let text = report_document::map(&report_document::text_object())?;
                    m.extend(text.borrow().clone());
                }
                let object = Rc::new(RefCell::new(m));
                form_doc::RichText::push(&field, object.clone())?;
                Ok(Value::Object(object))
            }
            Value::ListMethod(list, method) => {
                if method == "AddContext" {
                    let fuzzy = match values.get(1) {
                        None => false,
                        Some(Value::Bool(v)) => *v,
                        _ => return Err(Fault::api(7002, "")),
                    };
                    let text = values.first().map(Value::text).unwrap_or_default();
                    list.borrow_mut().add_context(text, fuzzy)?;
                    return Ok(Value::Null);
                }
                if method == "ToStream" {
                    return self.list_to_stream(&list.borrow(), &values);
                }
                if method == "FromStream" {
                    return self.list_from_stream(&mut list.borrow_mut(), &values);
                }
                if method == "Index" {
                    let id = record_list::oid(values.first().ok_or_else(|| Fault::api(7002, ""))?)?;
                    return self.list_index(&list.borrow(), id);
                }
                if method == "isBullet" { return Ok(Value::Bool(true)); }
                if method == "Weight" {
                    return self.list_weight(&list.borrow(), &values);
                }
                if method == "NumDocByOrder" {
                    let Some(index) = record_list::position(values.first())? else { return Ok(Value::numeric(0.0)); };
                    return Ok(Value::numeric(self.list_item(&list.borrow(), index)?.unwrap_or(0) as f64));
                }
                if method == "CRC" {
                    return self.list_crc(&list.borrow(), &values);
                }
                if method == "IsInArray" {
                    let id = record_list::oid(values.first().ok_or_else(|| Fault::api(7002, ""))?)?;
                    let list = list.borrow();
                    if list.ids.borrow().is_some() {
                        return Ok(Value::Bool(list.ids.contains(id)));
                    }
                    return Ok(Value::Bool(self.list_ids(&list)?.contains(&id)));
                }
                if method == "Delete" {
                    let removed = match values.as_slice() {
                        [Value::List(other)] => self.list_ids(&other.borrow())?,
                        [value] => vec![record_list::oid(value)?],
                        _ => return Err(Fault::api(7002, "")),
                    };
                    // Removes membership only. Persistent deletion is a
                    // separate Document/Database operation with its own gate.
                    let removed = removed.into_iter()
                        .collect::<std::collections::HashSet<_>>();
                    let target=list.borrow();
                    // Like Add, Delete on a fresh area list starts with an
                    // explicit, empty set instead of loading the entire area.
                    let mut ids = if target.is_fresh() {
                        Vec::new()
                    } else {
                        self.list_ids(&target)?
                    };
                    let before = ids.len();
                    ids.retain(|id| !removed.contains(id));
                    let changed = ids.len() != before;
                    *target.ids.borrow_mut() = Some(ids);
                    return Ok(Value::Bool(matches!(values.first(), Some(Value::List(_))) || changed));
                }
                if method == "Add" {
                    if values.len() != 1 {
                        return Err(Fault::api(7002, ""));
                    }
                    let incoming = if let Value::List(other) = &values[0] {
                        self.list_ids(&other.borrow())?
                    } else {
                        vec![record_list::oid(&values[0])?]
                    };
                    let list = list.borrow();
                    if !list.is_fresh() && list.ids.borrow().is_none() {
                        self.list_ids(&list)?;
                    }
                    let changed = list.ids.append(&incoming)?;
                    return Ok(Value::Bool(matches!(values.first(), Some(Value::List(_))) || changed));
                }
                if method == "Find" {
                    return self.find_list(&list, &values);
                }
                if method == "AddEmptyCondition" {
                    return self.list_empty_condition(&mut list.borrow_mut(), &values);
                }
                if method == "Condition" {
                    return list.borrow().condition(&values);
                }
                if method == "AddTemplate" {
                    let ([Value::List(other)] | [Value::List(other), Value::Bool(_)]) = values.as_slice() else {
                        return Err(Fault::api(7002, ""));
                    };
                    let (filters, residuals) = {
                        let other = other.borrow();
                        (other.conditions.clone(), other.literal_substrings.clone())
                    };
                    return list.borrow_mut().add_template(filters, residuals);
                }
                let incoming = if let Some(Value::List(other))=values.get(1) { Some(self.list_ids(&other.borrow())?) } else { None };
                self.list_condition(&mut list.borrow_mut(), &values, incoming.as_deref())
            }
            Value::CssMethod(css, method) => {
                if method == "insertRule" {
                    if values.is_empty() || values.len() > 2 {
                        return Err("insertRule expects rule[, index]".into());
                    }
                    let rule = values[0].text();
                    if rule.len() > 16384 || !rule.contains('{') || !rule.trim_end().ends_with('}')
                    {
                        return Err(Fault::api(812, ""));
                    }
                    let (selector,body)=rule.split_once('{').unwrap();
                    let rule=format!("{} {{{}}}",selector.trim(),body.trim_end().strip_suffix('}').unwrap().trim());
                    let mut rules = css.borrow_mut();
                    if rules.len() >= 1024 {
                        return Err("CSS rule limit".into());
                    }
                    let index = values
                        .get(1)
                        .map(Value::number)
                        .transpose()?
                        .unwrap_or(rules.len() as f64);
                    if index < 0.0 || index.fract() != 0.0 || index > rules.len() as f64 {
                        return Err(Fault::api(609,"Index out of range"));
                    }
                    rules.insert(index as usize, rule);
                    Ok(Value::numeric(index))
                } else {
                    if values.len() != 1 {
                        return Err("CSS rule method expects index".into());
                    }
                    let index = values[0].number()?;
                    let mut rules=css.borrow_mut();
                    if !index.is_finite() || index < 0.0 || index.fract() != 0.0 || index >= rules.len() as f64 {
                        return Err(Fault::api(609,"Index out of range"));
                    }
                    if method == "deleteRule" {
                        rules.remove(index as usize);
                        Ok(Value::Null)
                    } else {
                        Ok(Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from(
                            [("\0cssrule".into(),Value::Bool(true)),(
                                "cssText".into(),
                                Value::String(rules[index as usize].clone().into()),
                            )],
                        )))))
                    }
                }
            }
            Value::Native(n) => {
                match n.as_str() {
                "Object" => Err(Fault::api(7010, "")),
                "method.unbound" => Err(Fault::api(3, "Error: 3 Calling native methods stored in variables not supported")),
                "formList.SetContextString" | "formList.SetWhereObj" => {
                    let Some(Value::Object(part)) = receiver else { return Err("List node receiver missing".into()); };
                    let context = n.ends_with("SetContextString");
                    if context && !matches!(values.as_slice(), [_, Value::Bool(_)])
                        || !context && !matches!(values.as_slice(), [Value::Array(_)]) {
                        return Err("Invalid list metadata arguments".into());
                    }
                    part.borrow_mut().insert(if context {"Context"} else {"WhereObj"}.into(), values[0].clone());
                    if context {part.borrow_mut().insert("ContextAdvanced".into(),values[1].clone());}
                    Ok(Value::Null)
                }
                "Document.ReadFromStream" => self.read_kod_document(&values),
                "Document.ReadFromRTF" => self.read_rtf_document(&values),
                "replaceBkmarkCharsInRTF" => self.replace_rtf_bookmarks(&values),
                "workbook.regexp" if self.office.is_some() => {
                    let Some(Value::Regex(pattern)) = &receiver else { return Err(Fault::api(7002, "")); };
                    pattern.exec(&values)
                }
                // CanExecute is the KS capability query. It does not test
                // executable presence, grant I/O or start a host process.
                "shell.can_execute"=>{
                    if let Some(value)=values.first() {
                        if matches!(value, Value::ReadStream(_) | Value::Signal(_) | Value::TextStream(_) | Value::Regex(_)) {
                            return Err(boxed_scalar::mismatch());
                        }
                        self.required_text(value)?;
                    }
                    Ok(Value::Bool(true))
                }
                "shell.machine"=>Ok(Value::String(inet_addr::hostname().into())),
                "shell.login"=>Ok(shell_host::login()),
                "shell.to_string"=>Ok(Value::Null),
                "layout.activate"=>shell_host::activate(receiver.as_ref()),
                "attachment.shell" => self.attachment_shell(&values),
                name if name.starts_with("workbook.") => self.office.as_deref_mut()
                    .ok_or("Workbook methods require a local script context")?
                    .call(&name[9..], receiver.as_ref(), &values),
                "shell.stream" => self.shell_stream(&values),
                "Sleep" => {
                    let [Value::Number(Number::Integer(seconds))] = values.as_slice() else {
                        return Err(Fault::api(7002, "Type mismatch"));
                    };
                    let seconds = u64::try_from(*seconds).map_err(|_| Fault::api(7002, "Type mismatch"))?;
                    let deadline = std::time::Instant::now().checked_add(std::time::Duration::from_secs(seconds))
                        .ok_or_else(|| Fault::api(7002, "Type mismatch"))?;
                    loop {
                        crate::execution::check()?;
                        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                        if remaining.is_zero() { break; }
                        std::thread::sleep(remaining.min(std::time::Duration::from_millis(50)));
                    }
                    Ok(Value::Null)
                }
                n if n.starts_with("report.collection.") => self.report_collection_call(n.trim_start_matches("report.collection."),receiver.ok_or("Report receiver missing")?,&values),
                "report.text.set_fonts" => self.report_set_font_attributes(receiver, &values),
                "MkDir" | "Unlink" | "RmDir" => self.log_path_operation(&n, &values),
                "SetOutput" => {
                    match values.as_slice() {
                        [Value::HttpOutput] => self.output_stream = None,
                        [Value::ReadStream(s)] => self.output_stream = Some(s.clone()),
                        _ => return Err("SetOutput requires a stream".into()),
                    };
                    Ok(Value::Null)
                }
                "report.text.fonts" => report_text::font_attributes(receiver, &values),
                "path.SaveState" => self.save_path_settings(receiver),
                "settings.At" => self.settings_at(receiver,&values),
                "field.InsertText" => self.writable_insert_text(receiver, &values),
                "rtf.mapping" => {
                    let Some(Value::Object(map)) = receiver else { return Err("RTF mapping receiver missing".into()); };
                    let key=if values.len()==2 {values[0].text()}else{"converter".into()};
                    let value=values.last().cloned().ok_or("RTF mapping value missing")?;
                    map.borrow_mut().insert(key,value);
                    Ok(Value::Null)
                }
                "field.FromStream" => self.writable_from_stream(receiver, &values),
                "xml.Parse" => self.xml_parse(receiver, &values),
                "xml.SetEncoding" => {
                    let [value] = values.as_slice() else {
                        return Err("XML.SetEncoding expects charset".into());
                    };
                    let charset = value.text().to_ascii_lowercase();
                    if !matches!(charset.as_str(), "windows-1251" | "utf-8") {
                        return Err("unsupported XML charset".into());
                    }
                    let Some(Value::Object(parser)) = receiver else {
                        return Err("XML parser receiver missing".into());
                    };
                    let stream = parser.borrow().get("\0stream").cloned();
                    let Some(Value::ReadStream(stream)) = stream else {
                        return Err("XML stream missing".into());
                    };
                    stream.borrow_mut().charset = charset;
                    Ok(Value::Null)
                }
                name if name.starts_with("xml.report.") => {
                    self.report_xml_call(&name[11..], receiver, values.clone())
                }
                "Math.random" => {
                    let bits = std::hash::BuildHasher::hash_one(
                        &std::collections::hash_map::RandomState::new(),
                        std::time::SystemTime::now(),
                    );
                    Ok(Value::real((bits >> 11) as f64 / 9007199254740992.0))
                }
                name if name.starts_with("Math.") => {
                    math::call(name, &values)
                }
                "GetFindObjects" => self.get_find_objects(&values),
                "FindObjects.AddObject" => self.add_find_object(values.clone()),
                "toLog" => {
                    // The native call reads the first two typed values. Even
                    // integral doubles are distinct from integral KS arguments.
                    let oid = match values.first() {
                        Some(Value::Document(oid, _, _)) => i64::from(*oid),
                        Some(Value::Number(Number::Integer(n))) => *n,
                        _ => return Err(Fault::api(7002, "")),
                    };
                    let Some(Value::Number(Number::Integer(length))) = values.get(1) else {
                        return Err(Fault::api(7002, ""));
                    };
                    // The active connection owns these properties even if the
                    // caller is a method on a different object.
                    if let Some(Value::Object(connection)) = self.scopes[0].borrow().get("this") {
                        let mut fields = connection.borrow_mut();
                        fields.insert("LogNumDoc".into(), Value::integer(oid));
                        fields.insert("LogLength".into(), Value::integer(*length));
                    }
                    Ok(Value::Null)
                }
                name if name.starts_with("picture.") => self.picture_method(name, receiver, &values),
                name if name.starts_with("format.") => self.format_call(name, receiver, values.clone()),
                "Application.GenerateGUID" => {
                    // GUID text as returned by the host, including the braces.
                    let mut b = crate::settings::random_bytes::<16>()
                        .map_err(|e| format!("Application.GenerateGUID: {e}"))?;
                    b[6] = (b[6] & 0x0f) | 0x40;
                    b[8] = (b[8] & 0x3f) | 0x80;
                    let hex = format!("{:032X}", u128::from_be_bytes(b));
                    Ok(Value::String(format!("{{{}-{}-{}-{}-{}}}", &hex[..8], &hex[8..12],
                        &hex[12..16], &hex[16..20], &hex[20..]).into()))
                }
                "RegInfo.GetAttribute" => {
                    if values.len() != 1 {
                        return Err("RegInfo.GetAttribute expects one id".into());
                    }
                    let key = values[0].number()?.to_string();
                    let Some(Value::ReadOnlyObject(info)) = receiver else {
                        return Err("registration metadata receiver missing".into());
                    };
                    let value = info.borrow().get(&key).cloned().unwrap_or(Value::Null);
                    Ok(value)
                }
                "FindOrCreateHashObject" => {
                    if values.len() < 2 || values.len() > 4 {
                        return Err(
                            "FindOrCreateHashObject expects key, factory[, argument, version]"
                                .into(),
                        );
                    }
                    let Value::Function(factory) = &values[1] else {
                        return Err("hash factory must be a function".into());
                    };
                    // Execute in the request context; never cache user-dependent forms across users.
                    let result = self.invoke(
                        factory.clone(),
                        vec![values.get(2).cloned().unwrap_or(Value::Null)],
                        receiver,
                        "FindOrCreateHashObject".into(),
                    )?;
                    // The native object hash does not return a Boolean factory result.
                    // GenerateHashFormDocParam uses true to signal a URL was already rendered.
                    Ok(if matches!(result, Value::Bool(_)) {
                        Value::Null
                    } else {
                        result
                    })
                }
                "StartProfile" | "StopProfile" => {
                    if !values.is_empty() {
                        return Err("profile control expects no arguments".into());
                    }
                    if n == "StartProfile" {
                        self.profile = Some((std::time::Instant::now(), self.steps));
                    } else if let Some((start, steps)) = self.profile.take() {
                        eprintln!(
                            "KS profile: instructions={}, elapsed_us={}",
                            self.steps.saturating_sub(steps),
                            start.elapsed().as_micros()
                        );
                    }
                    Ok(Value::Null)
                }
                "escape" | "unescape" => {
                    let [value] = values.as_slice() else {
                        return Err("URL conversion expects one argument".into());
                    };
                    let s = value.text();
                    Ok(Value::String(if n == "unescape" {
                        url_codec::unescape(&s)?
                    } else {
                        url_codec::escape(&s)?
                    }.into()))
                }
                "stream.StopBuffMode" => {
                    self.commit_output_headers()?;
                    self.flush_http_stream()?;
                    Ok(Value::Null)
                }
                "eval" => {
                    if self.eval_depth >= 64 { return Err("eval depth limit".into()); }
                    let statements = match values.first() {
                        None | Some(Value::Null) => return Err(Fault::api(7005, "")),
                        Some(Value::String(source)) => {
                            let text = source.borrow();
                            if text.len() > 2 * 1024 * 1024 { return Err("eval size limit".into()); }
                            parser::parse_eval(&text)
                        }
                        Some(v @ (Value::Number(_) | Value::Bool(_))) => parser::parse_eval(&v.text()),
                        _ => return Err(Fault::api(7002, "")),
                    }.map_err(|code| Fault::api(code, ""))?;
                    // eval runs in the connection, outside the caller's
                    // activation. Restore it even on a caught KS exception.
                    let outer = self.scopes.split_off(1);
                    let receivers = std::mem::take(&mut self.with_objects);
                    self.eval_depth += 1;
                    let result = self.list(&statements);
                    self.eval_depth -= 1;
                    self.with_objects = receivers;
                    self.scopes.extend(outer);
                    match result.map_err(|e| match e {
                        Fault::Host(s) if s.contains("is not callable") => {
                            Fault::Script(Value::String(s.into()))
                        }
                        other => other,
                    })? {
                        Flow::Return(value) => Ok(value),
                        _ => Err("eval expression did not return a value".into()),
                    }
                }
                "parseFloat" => {
                    if values.is_empty() { return Ok(boxed_scalar::Scalar::NotANumber.value()); }
                    let input = values[0].text();
                    let text = input.trim_start();
                    let b = text.as_bytes();
                    let mut end = 0;
                    if b.first().is_some_and(|v| matches!(v, b'+' | b'-')) { return Ok(Value::integer(0)); }
                    if text[end..].starts_with("Infinity") {
                        return Ok(Value::numeric(if b.first() == Some(&b'-') {
                            f64::NEG_INFINITY
                        } else {
                            f64::INFINITY
                        }));
                    }
                    let mut digits = 0;
                    while end < b.len() && b[end].is_ascii_digit() {
                        digits += 1;
                        end += 1;
                    }
                    if b.get(end) == Some(&b'.') {
                        end += 1;
                        while end < b.len() && b[end].is_ascii_digit() {
                            digits += 1;
                            end += 1;
                        }
                    }
                    if digits == 0 {
                        return Ok(Value::integer(0));
                    }
                    if b.get(end).is_some_and(|v| matches!(v, b'e' | b'E')) {
                        let exponent = end;
                        end += 1;
                        if b.get(end).is_some_and(|v| matches!(v, b'+' | b'-')) {
                            end += 1;
                        }
                        let start = end;
                        while end < b.len() && b[end].is_ascii_digit() {
                            end += 1;
                        }
                        if end == start {
                            end = exponent;
                        }
                    }
                    // The implementation accumulates decimal places one at a time.
                    let token = &text[..end];
                    if !token.contains(['.', 'e', 'E']) {
                        let n = token.bytes().fold(0i64, |n,b| n.wrapping_mul(10).wrapping_add((b-b'0') as i64));
                        return Ok(Value::integer(n));
                    }
                    let negative = token.starts_with('-');
                    let token = token.trim_start_matches(['-', '+']);
                    let (mantissa, exponent) = token.split_once(['e', 'E']).unwrap_or((token, "0"));
                    let mut n = 0.0;
                    let mut divisor = 0.0;
                    for c in mantissa.bytes() {
                        if c == b'.' {
                            divisor = 10.0;
                        } else if divisor == 0.0 {
                            n = n * 10.0 + (c - b'0') as f64;
                        } else {
                            n += (c - b'0') as f64 / divisor;
                            divisor *= 10.0;
                        }
                    }
                    n *= 10f64.powf(exponent.parse().unwrap_or(0.0));
                    Ok(Value::real(if negative { -n } else { n }))
                }
                "FromBase64" | "ToBase64" => {
                    if values.len() != 1 {
                        return Err(format!("{n} expects one argument").into());
                    }
                    let input = match &values[0] {
                        Value::ReadStream(stream) => Some(stream.clone()),
                        Value::File(file) => {
                            let meta = std::fs::metadata(&file.path)
                                .map_err(|e| Fault::Script(Value::String(e.to_string().into())))?;
                            Some(file.input(&meta)?)
                        }
                        Value::LogFile(file) => {
                            let input = InputStream::value(&[]);
                            self.copy_writable_file(file, std::slice::from_ref(&input))?;
                            let Value::ReadStream(stream) = input else { unreachable!() };
                            stream.borrow_mut().position = 0;
                            Some(stream)
                        }
                        _ => None,
                    };
                    if let Some(stream) = input {
                        let mut stream=stream.borrow_mut();
                        if stream.closed { return Err("Base64 input stream is closed".into()); }
                        // Both conversions rewind the input. copyTo, by contrast,
                        // starts at the current cursor.
                        let bytes=&stream.data;
                        let output=if n=="ToBase64" {
                            base64::encode_bytes(bytes)?.into_bytes()
                        } else {
                            base64::decode_bytes(std::str::from_utf8(bytes).map_err(|_|"Invalid Base64 stream encoding")?)?
                        };
                        stream.position=stream.data.len();
                        stream.copied_write_end = None;
                        let Value::ReadStream(out) = InputStream::value(&output) else { unreachable!() };
                        out.borrow_mut().native_memory = true;
                        return Ok(Value::ReadStream(out));
                    }
                    Ok(Value::String(if n == "FromBase64" {
                        base64::decode(&values[0].text())?.into()
                    } else {
                        base64::encode(&values[0].text())?.into()
                    }))
                }
                "parseInt" => {
                    if values.is_empty() { return Ok(Value::integer(0)); }
                    // An explicit radix differs from the omitted automatic
                    // base. Native accepts integers and Number objects only.
                    let explicit_radix = match values.get(1) {
                        None => None,
                        Some(Value::Number(Number::Integer(n))) => Some(*n as i32),
                        Some(Value::Scalar(n)) if matches!(**n, boxed_scalar::Scalar::Number(_)) => Some(n.integer()?.integer().unwrap() as i32),
                        _ => return Err(boxed_scalar::mismatch()),
                    };
                    if explicit_radix.is_some_and(|n| !(2..=36).contains(&n)) { return Err(boxed_scalar::mismatch()); }
                    let text = values[0].text();
                    let mut text = text.trim_start();
                    // Native KS maps an empty/null mode to array index zero;
                    // classifforispr calls modeFormList[parseInt(nmode)]().
                    if text.is_empty() {
                        return Ok(Value::numeric(0.0));
                    }
                    let sign = if text.starts_with('-') {
                        text = &text[1..];
                        -1i64
                    } else {
                        if text.starts_with('+') {
                            text = &text[1..];
                        }
                        1i64
                    };
                    let mut radix = explicit_radix.unwrap_or(0);
                    if (radix == 0 || radix == 16)
                        && (text.starts_with("0x") || text.starts_with("0X"))
                    {
                        text = &text[2..];
                        radix = 16;
                    }
                    if radix == 0 {
                        radix = if text.len()>1 && text.starts_with('0') && text.bytes().take_while(u8::is_ascii_digit).all(|b| b <= b'7') { 8 } else { 10 };
                    }
                    let mut n = 0i64;
                    let mut count = 0;
                    for c in text.chars() {
                        let Some(d) = c.to_digit(radix as u32) else {
                            break;
                        };
                        n = n.wrapping_mul(radix as i64).wrapping_add(d as i64);
                        count += 1;
                    }
                    // The implementation returns integer zero when
                    // the text has no leading digits (including registry names).
                    Ok(Value::integer(if count == 0 { 0 } else { n.wrapping_mul(sign) }))
                }
                "char" => {
                    let n = boxed_scalar::host_integer(values.first().ok_or_else(boxed_scalar::mismatch)?)? as u8;
                    Ok(Value::String(if n == 0 { String::new() } else { crate::db::decode(&[n]) }.into()))
                }
                "KJSON.parse" => {
                    // Native converts the first argument to KS text, ignores
                    // later arguments and returns null for malformed JSON.
                    if matches!(values.first(), Some(Value::Object(_) | Value::Array(_))) { return Ok(Value::Null); }
                    let source = values.first().map(Value::text).unwrap_or_default();
                    kjson::parse(&source).map_err(Fault::from)
                }
                "KJSON.stringify" => kjson::stringify(&values).map(|s| Value::String(s.into())),
                "String" => Ok(Value::String(values.first().map(Value::text).unwrap_or_default().into())),
                "Number" => Ok(Value::numeric(values.first().map(Value::number).transpose()?.unwrap_or(0.0))),
                "Boolean" => Ok(Value::Bool(values.first().is_some_and(Value::truth))),
                "scalar.toString" => Ok(Value::String(receiver.as_ref().ok_or("missing scalar receiver")?.text().into())),
                "At" => {
                    if self.replica_startup {
                        return Ok(Value::Bool(true));
                    }
                    if values.is_empty() {
                        return Ok(Value::Bool(true));
                    }
                    let name = values[0].text();
                    if name.is_empty() || name.len() > 4096 || name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | '?' | '#')) {
                        return Ok(Value::Bool(false));
                    }
                    let when = match values.get(1) {
                        None => super::scheduler::When::Delay(0),
                        Some(Value::Number(Number::Integer(n))) => {
                            // Signed integer deadlines already in the past are due now.
                            let seconds = (*n).clamp(0, i32::MAX as i64) as u32;
                            super::scheduler::When::Delay(seconds)
                        }
                        Some(value) => {
                            let text = self.required_text(value)?;
                            let Some(w) = super::scheduler::parse_time(&text) else {
                                return Ok(Value::Bool(false));
                            };
                            w
                        }
                    };
                    let path = format!("{}/{}", self.path.trim_end_matches('/'), name);
                    if self.request_baseline.is_some() && !self.scheduled_request {
                        if let super::scheduler::When::Delay(seconds)=when {
                            if seconds==0 { self.authorize_exchange_submission()?; }
                            if let Some(accepted) = self.scheduler.post(&path, seconds) {
                                return Ok(Value::Bool(accepted));
                            }
                        }
                    }
                    let (now, day, minute) = super::scheduler::clock()?;
                    self.scheduler.schedule(
                        path,
                        when,
                        now,
                        day,
                        minute,
                    )?;
                    Ok(Value::Bool(true))
                }
                "Output" => Ok(self
                    .output_stream
                    .as_ref()
                    .map(|s| Value::ReadStream(s.clone()))
                    .unwrap_or(Value::HttpOutput)),
                "stream.Print" | "stream.PrintS" | "stream.write" => {
                    for v in &values {
                        let text = stream_codec::http_text(v.text());
                        if n == "stream.Print" {
                            self.write_filtered(&text)?;
                        } else {
                            let wr = self.write(&text);
                            wr?;
                        }
                    }
                    Ok(Value::Null)
                }
                _ => Err(format!("unknown native {n}").into()),
                }
            },
            Value::Definition(view)
                if label == "Struct" && matches!(receiver, Some(Value::Database(_))) =>
            {
                Ok(Value::Definition(view))
            }
            Value::Function(f) => self.invoke_values(f, &values, receiver, label.clone()),
            Value::Number(n)
                if label == "length"
                    && values.is_empty()
                    && matches!(
                        receiver,
                        Some(Value::File(_) | Value::ReadStream(_) | Value::HttpOutput)
                    ) =>
            {
                Ok(Value::Number(n))
            }
            // Lookup succeeded, but the KS value is not callable. This also
            // covers absent functions (undefined), unbound properties and
            // values returned by indexed access. Scripts may catch error 7010.
            // Failures inside a host implementation keep their original fault.
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::Decimal(_)
            | Value::String(_) | Value::Scalar(_) | Value::Object(_) | Value::Array(_)
            | Value::Database(_) | Value::Application(_) | Value::Paths(_)
            | Value::ReadOnlyObject(_) | Value::Definition(_) | Value::InetAddr(_) => {
                Err(Fault::api(7010, ""))
            }
            _ => Err(format!(
                "KS member or function '{label}' is not callable; host binding may be required"
            )
            .into()),
        }
        })();
        if let Err(error) = &result { self.diagnostic_native(&label, &values, error); }
        result
    }
    // Both `new` and stream reconstruction use the current constructor and
    // prototype. Stream data contains fields, not executable class definitions.
    fn construct_user(&mut self, f: Rc<Function>, values: &[Value]) -> Result<Value, Fault> {
        shared_graph::refresh(&f.properties)?;
        let mut fields = object_slots::empty();
        if let Some(Value::Object(proto)) = f.properties.borrow().get("prototype") {
            fields.insert("\0prototype".into(), Value::Object(proto.clone()));
        }
        fields.insert("\0constructor".into(), Value::Function(f.clone()));
        if let Some(name) = f.name.clone()
            .or_else(|| f.properties.borrow().get("\0name").map(Value::text))
        {
            fields.insert("\0typename".into(), Value::String(name.into()));
        }
        let object = Value::Object(Rc::new(RefCell::new(fields)));
        // KS retains the constructed instance even if the constructor returns
        // another object (unlike JavaScript). Side effects still take place.
        self.invoke_values(f, values, Some(object.clone()), "constructor".into())?;
        Ok(object)
    }
    fn invoke(
        &mut self,
        f: Rc<Function>,
        values: Vec<Value>,
        receiver: Option<Value>,
        _label: String,
    ) -> Result<Value, Fault> {
        self.invoke_values(f, &values, receiver, _label)
    }
    fn invoke_values(
        &mut self,
        f: Rc<Function>,
        values: &[Value],
        receiver: Option<Value>,
        _label: String,
    ) -> Result<Value, Fault> {
        let receiver = receiver.filter(|value| !class::receiver(value));
        self.invoke_bound_values(f, values, receiver, _label)
    }
    // Host callbacks (e.g. Stream.Escape) bind the host object explicitly.
    // Unlike ordinary Class extension calls, they must retain that receiver.
    fn invoke_bound_values(
        &mut self,
        f: Rc<Function>,
        values: &[Value],
        receiver: Option<Value>,
        _label: String,
    ) -> Result<Value, Fault> {
        // Keep a handle to an executing queue item solely for failure reporting
        // and capability checks. Its selection and all transitions belong to KS.
        if self.scheduled_request && self.scheduled_job.is_none() {
            if let Some(Value::Object(job)) = &receiver {
                self.observe_queue_item(job)?;
            }
        }
        shared_graph::refresh(&f.properties)?;
        let mut scope = HashMap::new();
        if f.local_assignments { scope.insert("\0local_assignments".into(), Value::Bool(true)); }
        let owner = receiver.unwrap_or(self.get("this")?);
        let receiver = match &owner {
            Value::Object(obj) => Some(Rc::downgrade(obj)),
            _ => None,
        };
        scope.insert("this".into(), owner);
        let args = CallArguments::new(values.to_vec());
        // Dynamic with bindings belong to the calling statement, not the callee.
        let outer_with = std::mem::take(&mut self.with_objects);
        let name = f.name.clone().or_else(|| f.properties.borrow().get("\0name").map(Value::text));
        if let Some(name) = name {
            let mut invocation = (*f).clone();
            invocation.activation_args = Some(args.clone());
            scope.insert(name, Value::Function(Rc::new(invocation)));
        }
        // Parameters shadow the invocation name. There is no implicit bare
        // `arguments` variable in native KS; globals/parameters keep that name.
        for (i, p) in f.params.iter().enumerate() {
            scope.insert(p.clone(), values.get(i).cloned().unwrap_or(Value::Null));
        }
        let outer_scopes = std::mem::replace(&mut self.scopes, f.env.as_ref().clone());
        self.scopes.push(Rc::new(RefCell::new(scope)));
        self.calls.push(CallFrame {
            label: _label.clone(),
            function: f.clone(),
            arguments: args,
            receiver,
            locals: self.scopes.last().unwrap().clone(),
            callsite: self.diagnostics.location.clone(),
        });
        let profile_start = if self.profile_functions {
            self.function_children.push(0);
            Some(std::time::Instant::now())
        } else {
            None
        };
        // Large linked cases legitimately exceed 64 nested KS calls. Grow the
        // native stack at this boundary instead of truncating the cascade or
        // overflowing the worker thread's stack. Execution stays on the same
        // thread, including its Rc/RefCell state and database locks.
        let r = stacker::maybe_grow(256 * 1024, 2 * 1024 * 1024, || self.list(&f.body));
        if let Err(error) = &r { self.diagnostic_fault(error); }
        self.calls.pop();
        if let Some(start) = profile_start {
            let elapsed = start.elapsed().as_micros();
            let child = self.function_children.pop().unwrap_or(0);
            if let Some(parent) = self.function_children.last_mut() {
                *parent += elapsed;
            }
            let entry = self.function_times.entry(_label.clone()).or_default();
            entry.0 += 1;
            entry.1 += elapsed;
            entry.2 += elapsed.saturating_sub(child);
        }
        self.scopes = outer_scopes;
        self.with_objects = outer_with;
        // Consume one function boundary for native nonlocal returns. Restore
        // scopes, arguments, with bindings and profiling before doing so.
        let r = match r {
            Err(Fault::Return(value, 0)) => Ok(Flow::Return(value)),
            Err(Fault::Return(value, depth)) => return Err(Fault::Return(value, depth - 1)),
            other => other,
        };
        let r = r.map_err(|e| match e {
            Fault::Host(s) => Fault::Host(format!("{_label}: {s}")),
            Fault::Script(v) => {
                if !self.authenticating && std::env::var_os("KODEKS_TRACE").is_some_and(|s| s == "1") {
                    eprintln!("KS exception through {_label}: {}", v.text());
                }
                Fault::Script(v)
            }
            other => other,
        })?;
        match r {
            Flow::Return(v) => Ok(v),
            Flow::Next => Ok(Value::Null),
            _ => Err("break/continue escaped function".into()),
        }
    }

    pub fn enable_report_stream(&mut self, sender: crate::server::streaming::Sender, preview: bool) {
        if preview || self.get("mode").is_ok_and(|v| v.text() == "1") {
            self.http_stream = Some(crate::server::streaming::Producer::new(sender));
        }
    }
    fn flush_http_stream(&mut self) -> Result<(), Fault> {
        if self.http_stream.is_none() {
            return Ok(());
        }
        let (code, headers) = self.response_headers(false)?;
        let compatible = crate::server::streaming::compatible(code, &headers);
        if !compatible && !self.http_stream.as_ref().unwrap().started() {
            self.http_stream = None;
            return Ok(());
        }
        if self.binary_output.is_some() {
            return Err("Binary output is not supported in an incremental HTML report".into());
        }
        self.http_stream.as_mut().unwrap().flush(&mut self.output, code, headers)?;
        Ok(())
    }
    pub fn take_binary_output(&mut self) -> Option<Vec<u8>> {
        self.binary_output.take()
    }
    pub fn render(&mut self, stmts: &[Stmt]) -> Result<String, String> {
        #[cfg(ks_jit)]
        jit::begin();
        self.clear_error_diagnostic();
        self.steps = 0;
        self.output.clear();
        self.binary_output = None;
        self.script_failed = false;
        let result = self.list(stmts);
        self.script_failed = matches!(result, Err(Fault::Script(_)));
        match result {
            Ok(Flow::Next | Flow::Return(_)) | Err(Fault::Return(..)) => {
                self.flush_http_stream().map_err(|e| e.to_string())?;
                Ok(std::mem::take(&mut self.output))
            }
            Err(error) => Err(error.to_string()),
            _ => Err("break/continue outside loop".into()),
        }
    }
    pub fn run(mut self, stmts: &[Stmt]) -> Result<String, String> {
        let result = self.render(stmts);
        #[cfg(ks_jit)]
        jit::report(self.steps);
        result
    }
}
// Break closure environment cycles when a catalog runtime is discarded.
// This is not a collector for arbitrary user-created object cycles.
impl Drop for Runtime<'_> {
    fn drop(&mut self) {
        let cells = self
            .closure_cells
            .get_mut()
            .iter()
            .chain(self.document_cells.get_mut().iter())
            .filter_map(std::rc::Weak::upgrade)
            .collect::<Vec<_>>();
        let mut seen = std::collections::HashSet::new();
        for c in cells {
            if seen.insert(Rc::as_ptr(&c) as usize) {
                c.borrow_mut().clear();
            }
        }
    }
}
fn array_index(key: &str, len: usize) -> Option<usize> {
    if key.is_empty()
        || (key.len() > 1 && key.starts_with('0'))
        || !key.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    key.parse::<usize>().ok().filter(|&i| i < len)
}
// KS distinguishes absent data from numeric zero. Keep this separate from
// number(): explicit conversions and LongDouble operations have other rules.
fn null_arithmetic(op: &str, left: &Value, right: &Value) -> Option<Result<Value, Fault>> {
    use Value::{Bool, Null, Number, String};
    match (op, left, right) {
        ("+" | "-", Null, Null)
        | ("*", Null, Null | Number(_))
        | ("*", Number(_), Null)
        | ("/", Null, Number(_)) => Some(Ok(Null)),
        ("-", Null, String(_))
        | ("-", String(_), Null)
        | ("*" | "/" | "%", Null, Null | Number(_) | Bool(_) | String(_))
        | ("*" | "/" | "%", Number(_) | Bool(_) | String(_), Null) => {
            Some(Err(Fault::Script(Value::ScriptException(format!(
                "Invalid operands for KS arithmetic operator {op}"
            )))))
        }
        _ => None,
    }
}
fn field_equal(a: &Value, b: &Value) -> bool {
    if let (Value::Object(_), Value::Object(_)) = (a, b) {
        if let Some(name) = class::name(a) {
            return class::name(b).as_deref() == Some(name.as_str());
        }
    }
    if let (Some(a), Some(b)) = (a.document_identity(), b.document_identity()) { return a == b; }
    for (doc, other) in [(a, b), (b, a)] {
        if let Some((_, oid)) = doc.document_identity() {
            match other { Value::Number(n) => return oid as f64 == *n,
                Value::String(s) => return s.borrow().parse::<u32>().ok() == Some(oid), _ => {} }
        }
    }
    if comparison::has_field(a, b) {
        if matches!(a, Value::Null) || matches!(b, Value::Null) { return false; }
        return comparison::text(a).ok().zip(comparison::text(b).ok())
            .is_some_and(|(a, b)| a == b);
    }
    match (a, b) {
        (Value::List(a),Value::List(b))=>a.same(b),
        (Value::Css(a),Value::Css(b))=>a.same(b),
        (Value::CssRules(a,_),Value::CssRules(b,_))=>Arc::ptr_eq(a,b),
        (Value::Bool(_), Value::String(s)) | (Value::String(s), Value::Bool(_)) => {
            let boolean = if matches!(a, Value::Bool(_)) { a } else { b };
            *boolean.text() == *s.borrow().as_str()
        }
        (Value::Number(a), Value::Number(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::InetAddr(a), Value::String(s)) | (Value::String(s), Value::InetAddr(a)) => a.first() == s.borrow().as_str(),
        (Value::EditDocument(d), Value::Number(_) | Value::String(_)) => {
            let d = d.borrow();
            field_equal(&Value::Document(d.oid, d.scope, d.properties.clone()), b)
        }
        (Value::Number(_) | Value::String(_), Value::EditDocument(d)) => {
            let d = d.borrow();
            field_equal(a, &Value::Document(d.oid, d.scope, d.properties.clone()))
        }
        (Value::Date(a), Value::Date(b)) => a.borrow().millis == b.borrow().millis,
        (Value::Date(date), Value::Number(n)) | (Value::Number(n), Value::Date(date)) => {
            date.borrow().millis as f64 == *n
        }
        (Value::Number(n), Value::String(s)) | (Value::String(s), Value::Number(n)) => *n.to_string() == *s.borrow().as_str(),
        (Value::Document(oid, _, _), Value::Number(n))
        | (Value::Number(n), Value::Document(oid, _, _)) => *oid as f64 == *n,
        (Value::Document(oid, _, _), Value::String(s))
        | (Value::String(s), Value::Document(oid, _, _)) => {
            s.borrow().trim().parse::<f64>().ok() == Some(*oid as f64)
        }
        _ => equal(a, b),
    }
}
fn array(values: impl IntoIterator<Item = Value>) -> Value {
    let mut fields: HashMap<_, _> = values
        .into_iter()
        .enumerate()
        .map(|(i, v)| (i.to_string(), v))
        .collect();
    fields.insert("length".into(), Value::numeric(fields.len() as f64));
    Value::Array(Rc::new(RefCell::new(fields)))
}
fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Signal(a), Value::Signal(b)) => Arc::ptr_eq(a, b),
        (Value::Mail(a), Value::Mail(b)) => a.same(b),
        (Value::Native(a),Value::Native(b)) if a=="Shell"=>b=="Shell",
        (Value::RegistryKey(a), Value::RegistryKey(b)) => Arc::ptr_eq(a, b),
        (Value::RegistryValue(a), Value::RegistryValue(b)) => Arc::ptr_eq(a, b),
        (Value::Scalar(a), Value::Scalar(b)) => !matches!(**a, boxed_scalar::Scalar::NotANumber) && Arc::ptr_eq(a, b),
        (Value::List(a),Value::List(b))=>a.same(b),
        (Value::Css(a),Value::Css(b))=>a.same(b),
        (Value::CssRules(a,_),Value::CssRules(b,_))=>Arc::ptr_eq(a,b),
        (Value::WritableField(a), Value::WritableField(b)) => {
            std::sync::Arc::ptr_eq(&a.identity, &b.identity)
        }
        (Value::EditDocument(a), Value::EditDocument(b)) => document_write::same(a, b),
        (Value::TempDocument(a), Value::TempDocument(b)) => Arc::ptr_eq(&a.state, &b.state),
        (Value::Volume(a, b), Value::Volume(c, d)) => a == c && b.id == d.id,
        (Value::Document(_, _, a), Value::Document(_, _, b)) => Rc::ptr_eq(a, b),
        (Value::StoredField(a), Value::StoredField(b)) => {
            std::sync::Arc::ptr_eq(a, b)
        }
        (Value::Database(a), Value::Database(b)) => Rc::ptr_eq(a, b),
        (Value::Date(a), Value::Date(b)) => Rc::ptr_eq(a, b),
        (Value::Function(a), Value::Function(b)) => Rc::ptr_eq(a, b),
        (Value::Null, Value::Null) => true,
        (Value::Number(a), Value::Number(b)) => a.strict_equal(*b),
        (Value::String(a), Value::String(b)) => a.same(b),
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Object(a), Value::Object(b))
        | (Value::Application(a), Value::Application(b))
        | (Value::Paths(a), Value::Paths(b))
        | (Value::Array(a), Value::Array(b))
        | (Value::OleArray(a), Value::OleArray(b))
        | (Value::Arguments(a), Value::Arguments(b))
        | (Value::ReadOnlyObject(a), Value::ReadOnlyObject(b)) => Rc::ptr_eq(a, b),
        (Value::Definition(a), Value::Definition(b)) => Arc::ptr_eq(a, b),
        (Value::Xml(a), Value::Xml(b)) => Arc::ptr_eq(a, b),
        (Value::InetAddr(a), Value::InetAddr(b)) => Arc::ptr_eq(a, b),
        (Value::FilePath(a), Value::FilePath(b)) => Arc::ptr_eq(a, b),
        (Value::Mutex(a), Value::Mutex(b)) => Arc::ptr_eq(a, b),
        (Value::LogFile(a), Value::LogFile(b)) => Arc::ptr_eq(a, b),
        (Value::ReadStream(a), Value::ReadStream(b)) => Arc::ptr_eq(&a.identity, &b.identity),
        (Value::File(a),Value::File(b))=>Rc::ptr_eq(&a.properties,&b.properties),
        (Value::RichField(a),Value::RichField(b))=>Rc::ptr_eq(a,b)||matches!((&a.borrow().shared,&b.borrow().shared),(Some(a),Some(b)) if Rc::ptr_eq(a,b)),
        (Value::TextStream(a),Value::TextStream(b)) | (Value::RichStream(a),Value::RichStream(b)) | (Value::TextField(a),Value::TextField(b)) => Arc::ptr_eq(a,b),
        (Value::Host(a), Value::Host(b)) => a.same(b),
        (Value::HashedData(a), Value::HashedData(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}
