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
#[path = "math.rs"]
mod math;
#[path = "boxed_scalar.rs"]
mod boxed_scalar;
#[path = "base64.rs"]
mod base64;
#[path = "compiled_runtime.rs"]
mod compiled_runtime;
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

#[path = "path_settings.rs"]
mod path_settings;
#[path = "system_settings.rs"]
mod system_settings;
#[path = "statistics_cache.rs"]
mod statistics_cache;
#[path = "error_diagnostics.rs"]
mod error_diagnostics;

#[path = "attachment_files.rs"]
mod attachment_files;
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
#[path = "exchange.rs"]
mod exchange;
#[path = "rtf_bookmarks.rs"]
mod rtf_bookmarks;
#[path = "document_write.rs"]
mod document_write;
#[path = "document_instance.rs"]
mod document_instance;

#[path = "file_access.rs"]
mod file_access;
#[path = "kjson.rs"]
mod kjson;

#[path = "form_doc.rs"]
mod form_doc;
#[path = "form_list.rs"]
mod form_list;
#[path = "packing_vars.rs"]
mod packing_vars;
#[path = "record_list.rs"]
mod record_list;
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
#[path = "xls_report.rs"]
mod xls_report;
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
    Keys(std::vec::IntoIter<Value>),
    Array { object: Object, next: usize },
}
impl Enumeration {
    fn next(&mut self) -> Option<Value> {
        match self {
            Self::Keys(keys) => keys.next(),
            Self::Array { object, next } => {
                let length = object.borrow().get("length").and_then(|v| v.number().ok()).unwrap_or(0.0) as usize;
                if *next >= length { return None; }
                let key = Value::integer(*next as i64);
                *next += 1;
                Some(key)
            }
        }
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
    native_memory: bool,
    data: Vec<u8>,
    // Stored rich text reports its encoded byte length, including font markers.
    encoded_extra: usize,
    position: usize,
    // copyTo preserves the destination read cursor but appends bytes. A
    // following write continues after those bytes until a read or explicit seek.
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
        if self.data.len().saturating_add(bytes.len()) > 16 * 1024 * 1024 {
            return Err("stream size limit".into());
        }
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
}
impl InputStream {
    fn copy_to(source:&Self,target:&Self)->Result<(),Fault> {
        fn copy(source:&mut StreamData,target:&mut StreamData)->Result<(),Fault> {
            if source.closed||target.closed {return Err("stream closed".into());}
            let count=source.data.len()-source.position;
            if target.data.len().saturating_add(count)>16*1024*1024 {return Err("stream size limit".into());}
            target.data.extend_from_slice(&source.data[source.position..]);
            if count!=0 {target.copied_write_end=Some(target.data.len());}
            source.position=source.data.len();Ok(())
        }
        if Arc::ptr_eq(&source.core,&target.core) {return Err("cannot copy a stream into itself".into());}
        // Opposite-direction copies acquire the same pair in the same order.
        if (Arc::as_ptr(&source.core) as usize)<(Arc::as_ptr(&target.core) as usize) {
            let mut a=source.borrow_mut();let mut b=target.borrow_mut();copy(&mut a,&mut b)
        } else {let mut b=target.borrow_mut();let mut a=source.borrow_mut();copy(&mut a,&mut b)}
    }
    fn borrow(&self)->std::sync::MutexGuard<'_,StreamData> { self.core.borrow() }
    fn borrow_mut(&self)->std::sync::MutexGuard<'_,StreamData> { self.core.borrow_mut() }
    fn value(data:&[u8])->Value {
        Self::from_core(Arc::new(super::shared_cell::Cell::new(StreamData {
            native_memory:false,data:data.to_vec(),encoded_extra:0,position:0,copied_write_end:None,
            charset:"windows-1251".into(),closed:false,
        })))
    }
    fn from_core(core:Arc<super::shared_cell::Cell<StreamData>>)->Value {
        Value::ReadStream(Rc::new(Self {identity:Arc::new(()),core,properties:Rc::new(RefCell::new(HashMap::from([
            ("Escape".into(),Value::Null),
            ("escapeStr".into(),Value::String("".into())),
            ("CharSet".into(),Value::Null),
        ])))}))
    }
    fn set_property(&self,key:&str,value:Value)->Result<(),Fault> {
        let memory={let core=self.borrow();if core.closed{return Err("stream closed".into());}core.native_memory};
        match key {
            "Escape"=>{self.properties.borrow_mut().insert(key.into(),value);Ok(())}
            "escapeStr"=>{self.properties.borrow_mut().insert(key.into(),Value::String(value.text().into()));Ok(())}
            "CharSet" if memory=>{
                // Native field-memory interfaces start without a charset label;
                // assigning UTF-8 leaves it empty. Each getter owns its options.
                let charset=value.text().to_lowercase();
                self.properties.borrow_mut().insert(key.into(),if charset=="windows-1251" {Value::String(charset.into())}else{Value::Null});Ok(())
            }
            _=>self.borrow_mut().set_property(key,value),
        }
    }
}
#[derive(Clone, Debug)]
enum Value {
    HashedData(hashed_data::Handle),
    HashedDataMethod(hashed_data::Handle, String),
    Xml(xml_ole::Handle),
    XmlMethod(xml_ole::Handle, String),
    EditDocument(document_write::Edit),
    EditMethod(document_write::Edit, String),
    WritableField(Rc<document_write::WritableField>),
    FormTab(Rc<form_doc::Tab>),
    FormTabMethod(Rc<form_doc::Tab>, String),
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
    Regex(regex::Regex),
    Mutex(Arc<super::mutex::NamedMutex>),
    MutexMethod(Arc<super::mutex::NamedMutex>, String),
    RegistryKey(u32),
    RegistryMethod(u32, String),
    DirStat(super::file_list::Entry),
    File(Rc<file_access::ReadFile>),
    // KS probes parent paths and configured exchange directories outside the root.
    // This is only a directory probe, never a handle for listing or reading them.
    DirectoryProbe(std::path::PathBuf),
    FileMethod(Rc<file_access::ReadFile>, String),
    FilePath(Arc<super::shared_cell::Cell<String>>),
    PathMethod(Arc<super::shared_cell::Cell<String>>, String),
    TempDocument(Rc<TempDocument>),
    TempMethod(Rc<TempDocument>, String),
    TextField(Arc<super::shared_cell::Cell<String>>),
    FieldMethod(Arc<super::shared_cell::Cell<String>>, String),
    TextStream(Arc<super::shared_cell::Cell<String>>),
    RichStream(Arc<super::shared_cell::Cell<String>>),
    StreamMethod(Arc<super::shared_cell::Cell<String>>, String),
    ReadStream(Rc<InputStream>),
    ReadStreamMethod(Rc<InputStream>, String),
    Date(super::date::Handle),
    DateMethod(super::date::Handle, String),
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
    Decimal(decimal::Decimal),
    DecimalMethod(decimal::Decimal, String),
    // Native `===` tests string identity; `==` compares its text. Cloning a
    // variable or argument must preserve identity, unlike a new literal.
    String(Rc<str>),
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
    StoredField(std::sync::Arc<document_fields::Field>),
    StoredFieldMethod(std::sync::Arc<document_fields::Field>, String),
    Document(u32, u32, Object),
    DocumentMethod(u32, u32, String, Object),
    StringMethod(String, String),
}
// Native 006e2a00 requests %.20g; its legacy CRT emits 17 significant digits.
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
            "{}e{}{abs:02}",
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
            Self::StoredField(f) => f.value()?.arithmetic_number(),
            Self::WritableField(f) => f.value()?.arithmetic_number(),
            Self::Date(d) => Ok(Number::host(d.borrow().millis)),
            Self::Document(oid, _, _) => Ok(Number::Integer(*oid as i64)),
            Self::EditDocument(d) => Ok(Number::Integer(d.borrow().oid as i64)),
            _ => Err(Fault::Script(Value::ScriptException("Invalid numeric operand".into()))),
        }
    }
    fn text(&self) -> String {
        if let Some((_, oid)) = self.document_identity() { return oid.to_string(); }
        match self {
            Self::EditDocument(d) => d.borrow().oid.to_string(),
            Self::WritableField(f) => f.snapshot().map(|f| f.display).unwrap_or_default(),
            Self::Document(oid, _, _) => oid.to_string(),
            Self::StoredField(field) => field.display.clone(),
            Self::Volume(_, v) => v.name.clone(),
            Self::DirStat(e) => e.name.clone(),
            Self::File(p) => p.path.to_string_lossy().into_owned(),
            Self::LogFile(p) => p.name.clone(),
            Self::DirectoryProbe(p) => p.to_string_lossy().into_owned(),
            Self::FilePath(s) => super::path::file_path_text(&s.borrow()),
            Self::Null => "".into(),
            Self::Array(_) | Self::Arguments(_) => String::new(),
            Self::Function(f) => if f.activation_args.is_some() { String::new() } else {
                f.name.clone().or_else(|| f.properties.borrow().get("\0name").map(Value::text)).unwrap_or_default()
            },
            Self::Xml(_) => "[object OLEobject]".into(),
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
            Self::Date(d) => {
                let p = d.borrow().parts();
                format!("{:02}.{:02}.{:04}", p[2], p[1] + 1, p[0])
            }
            Self::ReadOnlyObject(o) => o
                .borrow()
                .get("\0text")
                .map(Value::text)
                .unwrap_or_else(|| "[object Object]".into()),
            // Native Request.PathObject retains its directory properties but
            // renders as empty text: arxgiveout emits a query-relative URL.
            Self::Object(o) if matches!(o.borrow().get("\0typename"),
                Some(Self::String(kind)) if **kind == *"BaseVirtualDir") => String::new(),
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
            Self::String(s) => !s.is_empty(),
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
            Self::String(s) => Ok(if s.trim().is_empty() {
                0.0
            } else {
                s.trim().parse().unwrap_or(f64::NAN)
            }),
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
    fn api(code: u32, text: impl Into<String>) -> Self {
        Self::Script(Value::ApiException(code, text.into()))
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
    Schema(String),
    Io(String),
    Unsupported(String),
}
type Opener<'a> = Box<dyn Fn(&str, &[bool]) -> Result<crate::db::schema::Schema, OpenError> + 'a>;
pub struct Runtime<'a> {
    diagnostics: error_diagnostics::State,
    parsed_programs: HashMap<String, HashMap<String, Arc<Vec<Stmt>>>>,
    parsed_program_count: usize,
    parsed_source_bytes: usize,
    profile_functions: bool,
    function_times: HashMap<String, (u64, u128, u128)>,
    function_children: Vec<u128>,
    numeric_arrays: array_search::NumericSearchCache,
    schema_links: HashMap<(usize, u16, bool), (Object, Value)>,
    document_vars: RefCell<HashMap<(u32, u32), Object>>,
    // Active lock owners, not an OID-wide view of uncommitted fields.
    document_edits: RefCell<HashMap<(u32, u32), document_write::Edit>>,
    document_write_allowed: bool,
    bras_export_allowed: bool,
    cursor_projections: bool,
    schedule_export_allowed: bool,
    kod_snapshot_loaded: bool,
    scheduled_request: bool,
    registration_write_allowed: bool,
    attachment_write_allowed: bool,
    maintenance_allowed: bool,
    archive_access: archive::Access,
    exchange_access: exchange::Access,
    form_tabs: RefCell<HashMap<(u32, u32, u16), Rc<form_doc::Tab>>>,
    form_fields: RefCell<HashMap<(u32, u32, u16), Value>>,
    context_marks: HashMap<(u32, u32, usize), context_mark::Pattern>,
    rich_context_marks: HashMap<usize, (Rc<RefCell<form_doc::RichText>>, context_mark::Pattern)>,
    form_annotation_depth: usize,
    dbhost: Option<RefCell<Box<dyn super::database::DatabaseHost + 'a>>>,
    dbobjects: RefCell<HashMap<u32, Object>>,
    registry: Option<crate::db::registry::Registry>,
    settings_edit: Option<system_settings::Settings>,
    statistics_cache_allowed: bool,
    statistics_cache: Option<statistics_cache::Cache>,
    settings_generation: u64,
    startup_registry_defaults: bool,
    settings_key_initialization: bool,
    pub(crate) settings_revision: String,
    documents: Option<Documents<'a>>,
    data_root: Option<String>,
    preview_request: Option<crate::deletion_preview::Request>,
    log_root: Option<std::path::PathBuf>,
    opener: Option<Opener<'a>>,
    closure_cells: RefCell<Vec<std::rc::Weak<RefCell<HashMap<String, Value>>>>>,
    document_cells: RefCell<Vec<std::rc::Weak<RefCell<HashMap<String, Value>>>>>,
    attribute: Option<Box<dyn Fn(u32, &str) -> Result<u16, String> + 'a>>,
    with_objects: Vec<Value>,
    call_arguments: Vec<(Rc<Function>, Rc<CallArguments>)>,
    query: Option<Query<'a>>,
    pub scheduler: super::scheduler::Scheduler,
    scheduled_job: Option<Object>,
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
    pub(crate) distribution_generation: u64,
    instruction_limit: Option<usize>,
    eval_depth: usize,
    pub path: String,
    http_output: Object,
    http_input: Value,
    request_parameters: Vec<String>,
    user_scope: Option<u32>,
    profile: Option<(std::time::Instant, usize)>,
    output_stream: Option<Rc<InputStream>>,
    request_baseline: Option<(HashMap<String, Value>, Object, HashMap<String, Value>)>,
}
impl<'a> Runtime<'a> {
    pub fn new(path: &str) -> Self {
        let mut global = HashMap::new();
        global.insert(
            "this".into(),
            Value::Object(Rc::new(RefCell::new(HashMap::from([(
                "\0typename".into(),
                Value::String("BaseVirtualDir".into()),
            )])))),
        );
        Self {
            diagnostics: Default::default(),
            parsed_programs: HashMap::new(),
            parsed_program_count: 0,
            parsed_source_bytes: 0,
            profile_functions: std::env::var_os("KODEKS_PROFILE").is_some_and(|v| v == "1"),
            function_times: HashMap::new(),
            function_children: Vec::new(),
            numeric_arrays: Default::default(),
            schema_links: Default::default(),
            document_vars: Default::default(),
            document_edits: Default::default(),
            document_write_allowed: false,
            bras_export_allowed: false,
            cursor_projections: false,
            schedule_export_allowed: false,
            kod_snapshot_loaded: false,
            scheduled_request: false,
            registration_write_allowed: false,
            attachment_write_allowed: false,
            maintenance_allowed: false,
            archive_access: archive::Access::default(),
            exchange_access: exchange::Access::default(),
            form_tabs: Default::default(),
            form_fields: Default::default(),
            context_marks: Default::default(),
            rich_context_marks: Default::default(),
            form_annotation_depth: 0,
            dbhost: None,
            dbobjects: RefCell::new(HashMap::new()),
            registry: None,
            settings_edit: None,
            statistics_cache_allowed: false,
            statistics_cache: None,
            settings_generation: 0,
            startup_registry_defaults: false,
            settings_key_initialization: false,
            settings_revision: String::new(),
            documents: None,
            data_root: None,
            preview_request: None,
            log_root: crate::runtime_logs::configured_root(),
            opener: None,
            closure_cells: RefCell::new(Vec::new()),
            document_cells: RefCell::new(Vec::new()),
            attribute: None,
            with_objects: Vec::new(),
            call_arguments: Vec::new(),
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
            distribution_generation: 0,
            instruction_limit: None,
            eval_depth: 0,
            path: path.into(),
            http_output: Rc::new(RefCell::new(HashMap::new())),
            http_input: InputStream::value(&[]),
            request_parameters: Vec::new(),
            user_scope: None,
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
    pub fn with_opener(
        mut self,
        f: impl Fn(&str, &[bool]) -> Result<crate::db::schema::Schema, OpenError> + 'a,
    ) -> Self {
        self.opener = Some(Box::new(f));
        self
    }
    fn database(schema: &crate::db::schema::Schema, scope: u32) -> Value {
        let mut areas = HashMap::new();
        areas.insert("\0enumerate_numeric".into(), Value::Bool(true));
        for a in schema.areas.values() {
            let mut fields = HashMap::new();
            fields.insert("\0enumerate_numeric".into(), Value::Bool(true));
            fields.insert("Name".into(), Value::String(a.name.clone().into()));
            fields.insert("Area".into(), Value::numeric(a.id as f64));
            fields.insert("Tag".into(), Value::numeric(a.flags as f64));
            for f in a.fields.values() {
                let obj = Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
                    ("Name".into(), Value::String(f.name.clone().into())),
                    ("Attr".into(), Value::numeric(f.id as f64)),
                    ("Type".into(), Value::numeric(f.kind as f64)),
                    ("Tag".into(), Value::numeric(f.flags as f64)),
                    ("Link".into(), Value::numeric(f.reference as f64)),
                ]))));
                fields.insert(f.id.to_string(), obj.clone());
                fields.insert(f.name.clone(), obj);
            }
            let obj = Value::ReadOnlyObject(Rc::new(RefCell::new(fields)));
            areas.insert(a.id.to_string(), obj.clone());
            areas.insert(a.name.clone(), obj);
        }
        let db = Value::Database(Rc::new(RefCell::new(HashMap::from([
            ("\0scope".into(), Value::numeric(scope as f64)),
            (
                "Struct".into(),
                Value::ReadOnlyObject(Rc::new(RefCell::new(areas))),
            ),
        ]))));
        db
    }
    fn selected_schema_links(&mut self, args: &[Value]) -> Result<Value, Fault> {
        let [Value::ReadOnlyObject(structure), Value::Number(area), Value::Bool(all)] = args else {
            return Err("__codex_LinkFields expects schema, area, all-links flag".into());
        };
        if !area.is_finite() || area.fract() != 0.0 || !(0.0..=65535.0).contains(&area.as_f64()) {
            return Err("invalid link target area".into());
        }
        let key = (
            Rc::as_ptr(structure) as usize,
            if *all { 0 } else { area.as_f64() as u16 },
            *all,
        );
        if self
            .schema_links
            .values()
            .next()
            .is_some_and(|(owner, _)| !Rc::ptr_eq(owner, structure))
        {
            self.schema_links.clear();
        }
        if let Some((_, value)) = self.schema_links.get(&key) {
            return Ok(value.clone());
        }
        // Struct is immutable and gets a new identity on schema revision.
        // Retaining that identity prevents pointer reuse within this request.
        fn entries(map: &Object) -> Result<Vec<(u16, Value)>, Fault> {
            let map = map.borrow();
            if !matches!(map.get("\0enumerate_numeric"), Some(Value::Bool(true))) {
                return Err("expected native schema metadata".into());
            }
            let mut items = map
                .iter()
                .filter_map(|(k, v)| k.parse::<u16>().ok().map(|i| (i, v.clone())))
                .collect::<Vec<_>>();
            items.sort_by_key(|(i, _)| *i);
            Ok(items)
        }
        let mut result = HashMap::new();
        let mut count = 0;
        for (_, owner) in entries(structure)? {
            let Value::ReadOnlyObject(fields) = &owner else {
                return Err("invalid schema area".into());
            };
            for (_, field) in entries(fields)? {
                let Value::ReadOnlyObject(properties) = &field else {
                    return Err("invalid schema field".into());
                };
                let properties = properties.borrow();
                if matches!(properties.get("Type"),Some(Value::Number(n)) if *n==5.0)
                    && (*all || matches!(properties.get("Link"),Some(Value::Number(n)) if n==area))
                {
                    result.insert(
                        count.to_string(),
                        Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from([
                            ("0".into(), owner.clone()),
                            ("1".into(), field.clone()),
                        ])))),
                    );
                    count += 1;
                }
            }
        }
        result.insert("length".into(), Value::numeric(count as f64));
        let value = Value::ReadOnlyObject(Rc::new(RefCell::new(result)));
        if self.schema_links.len() >= 128 {
            self.schema_links.clear();
        }
        self.schema_links
            .insert(key, (structure.clone(), value.clone()));
        Ok(value)
    }
    fn deletion_preview(&mut self, args: &[Value]) -> Result<Value, Fault> {
        let [Value::Document(oid, scope, _), Value::Bool(cascade), Value::Bool(all), Value::Bool(table)] = args else {
            return Err("__codex_DeletePreview expects document and three flags".into());
        };
        let request = self.preview_request.clone();
        let cached = request.as_ref().filter(|r|!r.token.is_empty());
        let mut html = String::new();
        let ids = if *table && cached.is_some() {
            let request = cached.unwrap();
            if let Some(job) = request.job().filter(|j| j.oid==*oid && j.scope==*scope && j.cascade==*cascade && j.all==*all) {
                let (ids,controls) = job.page(request); html=controls; ids
            } else {
                html="<tr><td colspan=4>Срок хранения предварительного списка истёк или параметры изменились. Снимите и снова установите галку «Дополнительная информация», чтобы построить список заново.</td></tr>".into();
                Vec::new()
            }
        } else {
            if *table { self.write(&format!("<tr id=\"codex-preview-building-{oid}\"><td colspan=\"4\">Подготавливается полный список связанных объектов…</td></tr>"))?; }
            let host = self.dbhost.as_ref().ok_or("Deletion preview requires database")?.borrow();
            let Some(ids) = host.deletion_preview(*scope,*oid,*cascade,*all)? else { return Ok(Value::Null); };
            if *table && ids.len()>1000 {
                let request = request.as_ref().ok_or("Authenticated preview request is absent")?;
                let job = request.save(ids,*oid,*scope,*cascade,*all)?;
                let (ids,controls) = job.page(request); html=controls; ids
            } else { ids }
        };
        if *table { self.write(&format!("<script>(function(){{var p=document.getElementById('codex-preview-building-{oid}');if(p)p.remove();}})();</script>"))?; }
        if !html.is_empty() { self.write(&html)?; }
        self.dbhost.as_ref().ok_or("Deletion preview requires database")?.borrow().prepare_cursor(*scope,&ids)?;
        let count=ids.len();
        let mut values: HashMap<_,_> = ids.into_iter().enumerate().map(|(i,id)|(i.to_string(),Value::numeric(id as f64))).collect();
        values.insert("length".into(),Value::numeric(count as f64));
        Ok(Value::Array(Rc::new(RefCell::new(values))))
    }
    pub fn with_schema(self, schema: &crate::db::schema::Schema) -> Self {
        if let Value::Object(o) = &self.scopes[0].borrow()["this"] {
            let db = Self::database(schema, 0);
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
    pub(crate) fn update_directory_setting(
        &mut self,
        name: &str,
        value: &str,
        integer: bool,
    ) -> Result<(), String> {
        let value = if integer {
            Value::numeric(value.parse::<i32>().map_err(|_| "Некорректный REG_DWORD")? as f64)
        } else {
            Value::String(value.into())
        };
        if let Some(Value::Object(this)) = self.scopes[0].borrow().get("this") {
            this.borrow_mut().insert(name.into(), value);
        }
        Ok(())
    }
    pub(crate) fn clear_directory_setting(&mut self, name: &str) {
        if let Some(Value::Object(this)) = self.scopes[0].borrow().get("this") {
            this.borrow_mut().insert(name.into(), Value::Null);
        }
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
    fn database_for(&self, scope: u32) -> Result<Value, Fault> {
        self.synchronize_shared_database(scope)?;
        if let (Some(local), Some(db)) = (&self.shared_graph, &self.dbhost) {
            if let Some(scope) = db.borrow().export_scope(scope) { local.remember_scope(&scope)?; }
        }
        if let Some(o) = self.dbobjects.borrow().get(&scope) {
            return Ok(Value::Database(o.clone()));
        }
        let schema = self
            .dbhost
            .as_ref()
            .ok_or("DataBase host not configured")?
            .borrow()
            .schema(scope)?;
        let db = Self::database(&schema, scope);
        if let Value::Database(o) = &db {
            self.dbobjects.borrow_mut().insert(scope, o.clone());
        }
        Ok(db)
    }
    pub fn with_attribute_resolver(
        mut self,
        f: impl Fn(u32, &str) -> Result<u16, String> + 'a,
    ) -> Self {
        self.attribute = Some(Box::new(f));
        self
    }
    pub fn with_registry(mut self, registry: &crate::db::registry::Registry) -> Self {
        self.registry = Some(registry.clone());
        self.scopes[0]
            .borrow_mut()
            .insert("RegistryRoot".into(), Value::RegistryKey(registry.root));
        self
    }
    pub fn with_documents(
        mut self,
        reader: impl Fn(u32) -> Result<Option<crate::db::fields::Record>, String> + 'a,
    ) -> Self {
        self.documents = Some(Box::new(reader));
        self
    }
    pub fn with_loader(mut self, loader: impl Fn(u32, u16) -> Result<String, String> + 'a) -> Self {
        self.loader = Some(Box::new(loader));
        self
    }
    pub fn with_query(mut self, query: impl Fn(&str) -> Result<Vec<u32>, String> + 'a) -> Self {
        self.query = Some(Box::new(query));
        self
    }
    pub fn load(&mut self, source: &str) -> Result<(), String> {
        self.load_inner(source).map_err(|e| e.to_string())
    }
    pub fn parse_cached(&mut self, source: &str) -> Result<Arc<Vec<Stmt>>, String> {
        self.parse_cached_named(source, "dynamic KS")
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
    fn load_inner(&mut self, source: &str) -> Result<(), Fault> {
        let name = if self.startup_registry_defaults { format!("{}/startup", self.path) } else { "dynamic KS".into() };
        let ast = self.parse_cached_named(source, &name)?;
        self.load_program(&ast)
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
                let key = Self::property_key(&obj, self.eval(k)?);
                self.assign_member(obj, key, v)
            }
            _ => Err("invalid assignment target".into()),
        }
    }
    fn assign_member(&mut self, obj: Value, key: String, v: Value) -> Result<(), Fault> {
        if let Value::EditDocument(d)=&obj { self.synchronize_shared_database(d.borrow().scope)?; }
        if let Value::WritableField(f)=&obj { self.synchronize_shared_database(f.doc.borrow().scope)?; }
        let document_properties = obj.document_properties().or_else(|| match &obj {Value::ReadStream(s)=>Some(s.properties.clone()),_=>None});
        let tracked = match &obj { Value::Object(o) | Value::Array(o) | Value::Document(_, _, o) => Some(o), Value::Function(f)=>Some(&f.properties), _ => document_properties.as_ref() };
        let mutation = shared_graph::Mutation::begin(tracked, Some(&key))?;
        let result = self.assign_member_inner(obj, key, v);
        mutation.finish(result)
    }
    fn assign_member_inner(&mut self, obj: Value, key: String, v: Value) -> Result<(), Fault> {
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
        if matches!(obj, Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Scalar(_)) {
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
        } else { v };
        if let Value::TempDocument(doc) = &obj {
            if key == "NumDoc" {
                let oid = document_instance::oid(&v)?;
                let props = doc.borrow().properties.clone();
                let read = props.borrow().get("\0read_draft").cloned();
                if let Some(Value::EditDocument(d)) = read { return self.edit_set(d, &key, v); }
                props.borrow_mut().insert(key, Value::integer(oid as i64));
                return Ok(());
            }
            if document_instance::builtin(&key) && !matches!(key.as_str(), "Area" | "NumDoc") { return Ok(()); }
            if doc.borrow().properties.borrow().len() >= 10000 { return Err("Document member limit".into()); }
            doc.borrow().properties.borrow_mut().insert(key, v);
            return Ok(());
        }
        if let Value::ReadOnlyObject(o)=&obj {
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
 if let Ok(index)=key.parse::<usize>(){if index.to_string()==key{if index>=u32::MAX as usize{return Err("KS array index limit".into());}let old=map.get("length").unwrap().number()? as usize;if index>=old{map.insert("length".into(),Value::numeric((index+1) as f64));}map.insert(key,v);}}Ok(())},Value::Document(oid,scope,props)=>{if key=="Area" && self.document_write_allowed {return self.assign_stored_area(oid,scope,props.clone(),&v);}let o=props;if o.borrow().len()>10000{return Err("document member limit".into());}o.borrow_mut().insert(key,v);Ok(())},Value::TempDocument(d)=>{if !matches!(key.as_str(),"Area"|"NumDoc"){return Err("unsupported temporary document property".into());}d.borrow().properties.borrow_mut().insert(key,v);Ok(())},Value::Function(f)=>{if f.properties.borrow().len()>=10000{return Err("function property limit".into());}f.properties.borrow_mut().insert(key,v);Ok(())},Value::ReadStream(s)=>s.set_property(&key,v),Value::HttpOutput=>{if self.http_output.borrow().len()>=64{return Err("HTTP header limit".into());}self.http_output.borrow_mut().insert(key,v);Ok(())},Value::StoredField(_)=>Err(Fault::api(658,"Document must be locked before editing")),Value::ReadOnlyObject(_)=>Err("Application.Config writes require the native registry writer; source volumes remain read-only".into()),Value::Object(o)|Value::Application(o)=>{if o.borrow().len()>10000{return Err("KS object member limit".into());}o.borrow_mut().insert(key,v);Ok(())},_=>Err("property assignment requires an object".into())}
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
        .ok_or_else(|| {
            Fault::Script(Value::String(format!(
                "Document({oid}) absent from mounted volumes"
            ).into()))
        })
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
        self.dbhost
            .as_ref()
            .unwrap()
            .borrow()
            .metadata(scope, oid)?
            .ok_or_else(|| {
                Fault::api(603, format!("Document({oid}) absent from mounted volumes"))
            })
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
    pub(crate) fn allow_distribution_writes(&mut self, allowed: bool) {
        self.document_write_allowed = allowed;
    }
    pub(crate) fn distribution_choices_where(
        &self,
        id: u16,
        condition: &str,
    ) -> Result<String, String> {
        let host = self
            .dbhost
            .as_ref()
            .ok_or("database host missing")?
            .borrow();
        let schema = host.shared_schema(0)?;
        let area = schema.areas.get(&id).ok_or("Справочник отсутствует")?;
        let area_name = area.name.replace('"', "\"\"");
        let ids = host.query(0, &format!("SELECT OID FROM \"{area_name}\" {condition}"))?;
        let mut rows = Vec::new();
        for oid in ids {
            crate::execution::check()?;
            if let Some(meta) = host.metadata(0, oid)? {
                if meta.area == id {
                    if let Some(name) = meta.name {
                        let s = crate::db::decode(&name).replace(['\t', '\r', '\n'], " ");
                        rows.push((s, oid));
                    }
                }
            }
        }
        rows.sort_unstable();
        Ok(rows
            .into_iter()
            .map(|(s, oid)| format!("{oid}\t{s}\n"))
            .collect())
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
        let mut writable_job = false;
        let mut source_name = format!("Document({oid}, context={scope}).Execute({attr})");
        let ast = if self.dbhost.is_some() {
            let rec = self.read_document(oid, scope)?;
            if !rec.fields.iter().any(|f| f.compiled_code(attr).is_some()) { return Ok(Value::Null); }
            if let Some(name) = rec.string(1) { source_name.push_str(&format!(" {}", crate::db::decode(name))); }
            writable_job = self.scheduled_request
                && attr == 3
                && self.writable_job_principal(&rec.string(1).map(crate::db::decode).unwrap_or_default());
            if std::env::var_os("KODEKS_TRACE").is_some_and(|s| s == "1") {
                eprintln!(
                    "KS DataBase({scope}) Document({oid}).Execute({attr}): {}",
                    rec.string(1).map(crate::db::decode).unwrap_or_default()
                );
            }
            // Optional classifier scripts may be absent; native Execute then
            // returns null. Selection of source/bytecode is shared with URLs
            // and startup, independent of the record's OID or AIS version.
            let Some(ast) = self.record_program(&rec, attr, &source_name, |source|
                super::source_compat::document_source(oid, attr, source).into_owned())?
            else { return Ok(Value::Null); };
            ast
        } else {
            let source = self.loader
                .as_ref()
                .ok_or("Document.Execute requires database context")?(oid, attr)?;
            let source = super::source_compat::document_source(oid, attr, &source);
            self.parse_cached_named(&source, &source_name)?
        };
        let previous_write = self.document_write_allowed;
        let previous_export = self.bras_export_allowed;
        self.bras_export_allowed |= self.scheduled_request && self.bras_job_principal();
        writable_job |= self.bras_export_allowed;
        self.document_write_allowed |= writable_job;
        let result = self.execute_in_context(
            Some(context.unwrap_or_else(|| self.document(oid, scope))),
            |runtime| runtime.list(&ast),
        );
        self.document_write_allowed = previous_write;
        self.bras_export_allowed = previous_export;
        result.map_err(|e| match e {
            Fault::Host(s) => Fault::Host(format!("Document({oid}).Execute({attr}): {s}")),
            e => e,
        })
    }
    fn execute_code(&mut self, source: &str, context: Option<Value>) -> Result<Value, Fault> {
        self.execute_code_named(source, context, "Execute(dynamic KS)")
    }
    fn execute_code_named(&mut self, source: &str, context: Option<Value>, name: &str) -> Result<Value, Fault> {
        self.execute_in_context(context, |runtime| {
            let ast = runtime.parse_cached_named(source, name).map_err(Fault::Host)?;
            runtime.list(&ast)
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
    pub fn set_instruction_limit(&mut self, limit: usize) {
        self.instruction_limit = Some(limit);
    }
    pub fn finish_function_profile(&mut self) {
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
            && !self.http_output.borrow().get("\0buffering").is_some_and(Value::truth)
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
                self.invoke(
                    filter.clone(),
                    vec![Value::String(ch.to_string().into())],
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
            "Shell" => Ok(Value::Object(Rc::new(RefCell::new(HashMap::from([
                ("Execute".into(), Value::Native("attachment.shell".into())),
                ("ExecuteStart".into(), Value::Native("shell.stream".into())),
            ]))))),
            "RegistryRoot" => Err(format!("{n}: host binding not configured").into()),
            "DriverManager" => Ok(Value::Host(super::host::Handle::Manager)),
            "null" | "undefined" => Ok(Value::Null),
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            "StartProfile"
            | "__codex_LinkFields"
            | "__codex_DeletePreview"
            | "__codex_MgmtExport"
            | "__codex_MgmtImport"
            | "__codex_ArchiveLegacyEntry"
            | "__codex_ArchiveBeginWrite"
            | "__codex_ExchangeBeginWrite"
            | "__codex_ExchangeAutoCourt"
            | "__codex_ExchangeAutoFinish"
            | "__codex_ExchangeInit"
            | "__codex_ExchangeCleanup"
            | "__codex_ExchangePack"
            | "__codex_ExchangeUnpack"
            | "__codex_ExchangeDeliver"
            | "__codex_ExchangeMailSend"
            | "__codex_ExchangeFtpList"
            | "__codex_ExchangeFtpSend"
            | "__codex_ExchangeReceive"
            | "__codex_ExchangeStage"
            | "__codex_ExchangeAck"
            | "replaceBkmarkCharsInRTF"
            | "StopProfile"
            | "escape"
            | "unescape"
            | "eval"
            | "parseInt"
            | "parseFloat"
            | "FromBase64"
            | "ToBase64"
            | "pPath"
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
            | "toLog"
            | "Sleep"
            | "MkDir"
            | "RmDir"
            | "Unlink"
            | "FindOrCreateHashObject" => Ok(Value::Native(n.into())),
            _ => return Ok(None),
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
                while self.eval(c)?.truth() {
                    match self.stmt(b)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
            }
            Stmt::For(init, c, step, b) => {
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
                }
            }
            Stmt::Throw(e) => return Err(Fault::Script(self.eval(e)?)),
            Stmt::Rethrow => {
                if let Some(snapshot) = self.diagnostics.caught.last() {
                    self.diagnostics.fault = snapshot.clone();
                }
                return Err(self
                    .caught
                    .last()
                    .cloned()
                    .map(Fault::Script)
                    .unwrap_or_else(|| Fault::Host("rethrow outside catch".into())))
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
                let value = self.eval(source)?;
                let mut keys = self.enumerate(value)?;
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
                while let Some(key) = keys.next() {
                    self.tick()?;
                    self.assign(&target, key)?;
                    match self.stmt(body)? {
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                        _ => {}
                    }
                }
            }
            Stmt::Do(body, condition) => loop {
                match self.stmt(body)? {
                    Flow::Break => break,
                    Flow::Return(v) => return Ok(Flow::Return(v)),
                    _ => {}
                }
                if !self.eval(condition)?.truth() {
                    break;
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
    fn enumerate(&mut self, value: Value) -> Result<Enumeration, Fault> {
        if let Value::Array(o) | Value::Object(o) = &value {shared_graph::refresh(o)?;}
        // Enumerate numeric positions, including holes, against the current
        // length. Growing an array inside the loop adds iterations in KS 5.3.
        // Keep a cursor, not a Vec with one allocation per empty position.
        if let Value::Array(object) | Value::Arguments(object) = value {
            return Ok(Enumeration::Array { object, next: 0 });
        }
        self.enumeration_keys(value).map(|keys| Enumeration::Keys(keys.into_iter()))
    }
    fn enumeration_keys(&mut self, value: Value) -> Result<Vec<Value>, Fault> {
        if let Value::WritableField(f) = &value {
            return self.enumeration_keys(Value::StoredField(Arc::new(f.snapshot()?)));
        }
        if let Value::Array(o) | Value::Object(o) = &value {shared_graph::refresh(o)?;}
        let numeric_keys = matches!(
            &value,
            Value::Array(_) | Value::Arguments(_) | Value::List(_) | Value::StoredField(_) | Value::Database(_)
        );
        let mut keys = match value {
            Value::RichField(f) => (0..f.borrow().len()?).map(|i|i.to_string()).collect(),
            Value::StoredField(f) => (0..f.text_object_count()?)
                .map(|i| i.to_string())
                .collect(),
            Value::List(list) => (0..self.list_len(&list.borrow())?)
                .map(|i| i.to_string())
                .collect(),
            Value::Database(o) => {
                let scope = Self::db_scope(&o)?;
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
                if let Some((_, _, baseline)) = &self.request_baseline {
                    if matches!(self.scopes[0].borrow().get("this"), Some(Value::Object(connection)) if Rc::ptr_eq(connection, &o))
                    {
                        keys.retain(|k| {
                            self.request_parameters.contains(k)
                                || (!baseline.contains_key(k)
                                    && !matches!(k.as_str(), "Request" | "Globals"))
                        });
                    }
                }
                keys
            }
            Value::ReadOnlyObject(o) => {
                let o = o.borrow();
                o.keys()
                    .filter(|k| {
                        !k.starts_with('\0')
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
            Value::Array(o) | Value::Arguments(o) => {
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
        keys.sort_by(|a, b| match (a.parse::<usize>(), b.parse::<usize>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
            _ => a.cmp(b),
        });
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
        let mut current = Some(o.clone());
        let mut seen = std::collections::HashSet::new();
        while let Some(o) = current {
            if seen.len() >= 64 || !seen.insert(Rc::as_ptr(&o) as usize) {
                return Err("prototype chain cycle/depth limit".into());
            }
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
            Value::String(s) => !s.is_empty() && !s.chars().next().unwrap().is_alphabetic()
                && !s.bytes().all(|b| b.is_ascii_digit()),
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
        if matches!(base, Value::Array(_)) {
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
        match &base {
            Value::Database(o) => self.synchronize_shared_database(Self::db_scope(o)?)?,
            Value::Volume(scope, _) => self.synchronize_shared_database(*scope)?,
            _ => {},
        }
        if let Value::Array(o) | Value::Object(o) | Value::ReadOnlyObject(o) | Value::Document(_, _, o) = &base { shared_graph::refresh(o)?; }
        if let Value::Function(f) = &base { shared_graph::refresh(&f.properties)?; }
        if let Value::ReadStream(s)=&base {shared_graph::refresh(&s.properties)?;}
        if let Some(properties) = base.document_properties() { shared_graph::refresh(&properties)?; }
        if base.document_properties().is_some() && document_instance::method(&key) { return Ok(Value::Null); }
        if let Value::Document(_, _, props) = &base {
            let draft = props.borrow().get("\0read_draft").cloned();
            if let Some(Value::EditDocument(d)) = draft { return self.edit_property(d, key); }
        }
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
        }
        if let Value::Object(o) = &base {
            if let Some(Value::String(kind))=o.borrow().get("\0report_collection") {
                if (**kind==*"rows" && matches!(key.as_str(),"Add"|"Remove")) ||
                    (**kind==*"parts" && matches!(key.as_str(),"InsertText"|"InsertTable"|"Insert"|"TextLength")) {
                    return Ok(Value::Native(format!("report.collection.{key}")));
                }
            }
        }
        match (base, key.as_str()) {
            (Value::Scalar(_), _) => Ok(Value::Null),
            (Value::Native(n), _) if n == "String" && key.parse::<i64>().is_ok() => Ok(Value::Null),
            (Value::Native(n), "styles") if n=="KodeksFormatRTFWriter" => {
                Ok(self.rtf_styles.borrow_mut().get_or_insert_with(report_rtf::styles).clone())
            }
            (Value::Native(n), "ReadFromStream") if n == "Document" => {
                Ok(Value::Native("Document.ReadFromStream".into()))
            }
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
                Ok(Value::DateMethod(super::date::Date { millis: 0.0 }.handle(), key)),
            (Value::Native(n), "stringify" | "parse") if n == "KJSON" => {
                Ok(Value::Native(format!("KJSON.{key}")))
            }
            (Value::Native(n), _) if n == "Math" => Ok(math::property(&key)),
            (Value::StoredField(f), _) if key.parse::<usize>().is_ok() =>
                f.text_object(key.parse::<usize>().unwrap()),
            (Value::RichField(text), "InsertText" | "InsertTable" | "Insert" | "TextLength" | "InsertList" | "MarkContext") => {
                Ok(Value::RichMethod(text, key))
            }
            (Value::RichField(text), "length") => if text.borrow().report {Ok(Value::Null)}else{Ok(Value::numeric(text.borrow().len()? as f64))},
            (Value::RichField(text), _) if key.parse::<usize>().is_ok() => Ok(text.borrow().at(key.parse::<usize>().unwrap())?.map(Value::Object).unwrap_or(Value::Null)),
            (Value::FormTab(tab), "isEmpty") => Ok(Value::FormTabMethod(tab, key)),
            (Value::FormTab(tab), _) => Ok(match key.as_str() {
                "name" => Value::String(tab.name.clone().into()),
                "attr" => Value::numeric(tab.attr as f64),
                "type" => Value::numeric(if tab.kind == "text" { 1.0 } else { 16.0 }),
                "fullText" => Value::Bool(false),
                _ => Value::Null,
            }),
            (
                Value::List(list),
                "AddCondition" | "Add" | "Find" | "AddEmptyCondition" | "Delete" | "IsInArray" | "CRC" | "NumDocByOrder",
            ) => { let _=list; Ok(Value::Null) },
            (Value::List(list), "Size" | "length") => {
                Ok(Value::numeric(self.list_len(&list.borrow())? as f64))
            }
            (Value::List(list), "Area") => Ok(Value::numeric(list.borrow().area as f64)),
            (Value::List(list), "isReverse") => Ok(Value::Bool(list.borrow().ids.reverse.get())),
            (Value::List(_), "Context") => Ok(Value::Null),
            (Value::List(list), "Order") => Ok(list.borrow().order.as_ref()
                .and_then(|fields| fields.first()).map(|attr| Value::numeric(*attr as f64))
                .unwrap_or(Value::numeric(0.0))),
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
            (Value::Signal(_), _) => Ok(Value::Null),
            (Value::Mutex(m), "Lock" | "TryLock" | "UnLock") => Ok(Value::MutexMethod(m, key)),
            (Value::RegistryKey(id), "Name") => Ok(Value::String(
                self.registry
                    .as_ref()
                    .ok_or("RegistryRoot not configured")?
                    .key(id)?
                    .name
                    .clone().into(),
            )),
            (Value::RegistryKey(id), "Key") => Ok(Value::numeric(id as f64)),
            (Value::RegistryKey(id), _) => Ok(Value::RegistryMethod(id, key)),
            (Value::Null, _) => Err(Fault::api(7010, "")),
            (Value::StoredField(f), "Attr") => Ok(Value::numeric(f.data().id as f64)),
            (Value::StoredField(f), "Type") => Ok(Value::numeric(f.data().wire_type as f64)),
            (Value::StoredField(f), "Value") => f.value(),
            (Value::StoredField(f), "NumDoc") if f.data().wire_type == 5 => f.value(),
            (Value::StoredField(f), "TextLength" | "ToStream" | "MarkContext")
                if f.data().wire_type == 4 =>
            {
                Ok(Value::StoredFieldMethod(f, key))
            }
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
                    "CharSet" if s.native_memory => Ok(stream.properties.borrow().get("CharSet").cloned().unwrap_or(Value::Null)),
                    "CharSet" => Ok(Value::String(s.charset.clone().into())),
                    "escapeStr" => Ok(stream.properties.borrow().get("escapeStr").cloned().unwrap_or(Value::Null)),
                    "Escape" => Ok(stream.properties.borrow().get("Escape").cloned().unwrap_or(Value::Null)),
                    "read" | "readByte" | "readLine" | "reset" | "close" | "copyTo" | "Print"
                    | "PrintS" | "write" | "skip" => {
                        Ok(Value::ReadStreamMethod(stream.clone(), key))
                    }
                    _ => Err(format!("unsupported input stream member {key}").into()),
                }
            }
            (
                Value::HttpOutput,
                "read" | "readByte" | "readLine" | "reset" | "copyTo" | "length",
            ) => self.member(self.http_input.clone(), key),
            (
                Value::HttpOutput,
                "Print" | "PrintS" | "write" | "StopBuffMode" | "StartBuffMode",
            ) => Ok(Value::Native(format!("stream.{key}"))),
            (Value::HttpOutput, _) => Ok(self
                .http_output
                .borrow()
                .get(&key)
                .cloned()
                .unwrap_or(Value::Null)),
            (Value::LogFile(file), "CharSet") => Ok(Value::String(file.charset.borrow().clone().into())),
            (Value::LogFile(file), _) => Ok(Value::LogMethod(file, key)),
            (Value::Document(_, scope, _), "Base") => self.database_for(scope),
            (Value::Document(oid, scope, _), "Volume") => Ok(Value::Volume(
                scope,
                self.dbhost
                    .as_ref()
                    .ok_or("Document.Volume requires database context")?
                    .borrow()
                    .document_volume(scope, oid)?,
            )),
            (Value::Document(oid, _scope, _), "NumDoc") => Ok(Value::numeric(oid as f64)),
            (Value::Document(oid, scope, _), "Ver") => {
                if let Some(host) = &self.dbhost {
                    if let Some(version) = host.borrow().document_revision(scope, oid)? {
                        return Ok(Value::numeric(version as f64));
                    }
                }
                // Opaque content revision for this read-only runtime's cache keys.
                use std::hash::{Hash, Hasher};
                let record = self.read_document(oid, scope)?;
                let mut hash = std::collections::hash_map::DefaultHasher::new();
                format!("{record:?}").hash(&mut hash);
                Ok(Value::String(format!("{:016x}", hash.finish()).into()))
            }
            (Value::Document(oid, scope, _), "Area") => Ok(Value::numeric(
                self.document_metadata(oid, scope)?.area as f64,
            )),
            (Value::Document(_, _, _), "Locked") => Ok(Value::Bool(false)),
            (Value::Document(oid, scope, _), "AreaName") => {
                let area = self.document_metadata(oid, scope)?.area;
                let structure = self.member(self.database_for(scope)?, "Struct".into())?;
                let definition = self.member(structure, area.to_string())?;
                self.member(definition, "Name".into())
            }
            (Value::Document(oid, scope, _), "Name") => Ok(self
                .document_metadata(oid, scope)?
                .name
                .map(|b| Value::String(crate::db::decode(&b).into()))
                .unwrap_or(Value::Null)),
            (Value::DirStat(e), "Name") => Ok(Value::String(e.name.into())),
            (Value::DirStat(e), "lastModified") => Ok(Value::numeric(e.modified)),
            (Value::DirStat(e), "length") => Ok(Value::numeric(e.size as f64)),
            (Value::File(p), "length") => Ok(Value::numeric(
                std::fs::metadata(&p.path)
                    .map_err(|e| Fault::Script(Value::String(e.to_string().into())))?
                    .len() as f64,
            )),
            (Value::File(p), "CharSet") => Ok(Value::String(p.charset()?.into())),
            (Value::File(p), _) => Ok(Value::FileMethod(p, key)),
            (Value::DirectoryProbe(p), "isDirectory") => {
                Ok(Value::FileMethod(file_access::ReadFile::new(p), key))
            }
            (Value::DirectoryProbe(_), _) => Err(format!(
                "File.{key}: directory probe supports only existence and isDirectory checks"
            )
            .into()),
            (Value::FilePath(p), _) => Ok(Value::PathMethod(p, key)),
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
            (Value::TempDocument(d), "NewField" | "Compile" | "Execute" | "Attr" | "Lock" | "Unlock" | "Write" | "TestRead") => {
                Ok(Value::TempMethod(d, key))
            }
            (Value::TempDocument(d), _) => self.temporary_property(d, key),
            (Value::TextField(t), "InsertText") => Ok(Value::FieldMethod(t, key)),
            (Value::TextStream(t), "Print" | "PrintS") => Ok(Value::StreamMethod(t, key)),
            (Value::RichStream(t), "Print" | "PrintS") => {
                Ok(Value::StreamMethod(t, format!("rich.{key}")))
            }
            (Value::Date(d), _) => Ok(Value::DateMethod(d, key)),
            (Value::Database(o), "Open" | "Remove" | "OpenExclusive" | "Create" | "FindAllValuesByAttribute") => {
                Ok(Value::DatabaseMethod(o, key))
            }
            (Value::Database(o), _) => {
                let scope = Self::db_scope(&o)?;
                if let Some(host) = &self.dbhost {
                    if key == "NumberOfVolums" {
                        return Ok(Value::numeric(host.borrow().volumes(scope)?.len() as f64));
                    }
                    if key == "Struct" {
                        let revision = host.borrow().schema_revision();
                        if matches!(o.borrow().get("\0schema_revision"),Some(Value::Number(n)) if *n==revision as f64)
                        {
                            return Ok(o.borrow()["Struct"].clone());
                        }
                        let Value::Database(db) =
                            Self::database(&host.borrow().schema(scope)?, scope)
                        else {
                            unreachable!()
                        };
                        let v = db.borrow()["Struct"].clone();
                        o.borrow_mut().insert("Struct".into(), v.clone());
                        o.borrow_mut()
                            .insert("\0schema_revision".into(), Value::numeric(revision as f64));
                        return Ok(v);
                    }
                    if let Ok(i) = key.parse::<usize>() {
                        return Ok(host
                            .borrow()
                            .volumes(scope)?
                            .get(i)
                            .map(|v| Value::Volume(scope, v.clone()))
                            .unwrap_or(Value::Null));
                    }
                }
                Ok(o.borrow().get(&key).cloned().unwrap_or(Value::Null))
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
                    "Struct" => {
                        let Value::Database(db) =
                            Self::database(&host.borrow().volume_schema(scope, v.id)?, scope)
                        else {
                            unreachable!()
                        };
                        let structure = db.borrow()["Struct"].clone();
                        Ok(structure)
                    }
                    "FileName" => Ok(Value::String(v.name.into())),
                    "toString" => Ok(Value::StringMethod(v.name, key)),
                    "name" => Ok(Value::String(v.title.into())),
                    "updatenum" => Ok(Value::numeric(v.update as f64)),
                    "DataBase" => self.database_for(scope),
                    "readOnly" | "noWriteAccess" => {
                        Ok(Value::Bool(!host.borrow().volume_writable(scope, v.id)?))
                    }
                    "OpenExclusive" => Ok(Value::Bool(false)),
                    _ => Err(format!("Volume.{key} is not implemented").into()),
                }
            }
            // AppObj case 0x7fff000f (005a9da9 -> 005ab500) wraps
            // the execution context's database (+0x4c), not config.db4.
            // Scope 0 is this catalog runtime's default database.
            (Value::Application(_), "DataBase") => self.database_for(0),
            (Value::Application(_), "OSversion") => Ok(Value::String(format!(
                "{} · {} ({} bit)",
                std::env::consts::OS,
                std::env::consts::ARCH,
                usize::BITS
            ).into())),
            (Value::Application(_), "RuntimeVersion") => Ok(Value::String(format!(
                "codex-AIs {} · {} ({} bit)",
                crate::product::version(),
                std::env::consts::ARCH,
                usize::BITS
            ).into())),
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
            (Value::Application(_), "RuntimeListenAddress") => Ok(Value::String(format!(
                "{}:{}",
                std::env::var("KODEKS_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
                crate::listen_config::effective_port(self.registry.as_ref())?
            ).into())),
            (Value::Native(n), "UseWinInet") if n == "InetConnection" => Ok(Value::Bool(false)),
            // Compatibility identity used by mp__ctxGetKsContext, recovered from
            // AppObj (005ab204, 005a9340). Toolbar/UserAgent are absent in kodweb.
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
                if json.len() > 16384 {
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
            (Value::Application(o), _) => o.borrow().get(&key).cloned().ok_or_else(|| {
                Fault::Host(format!("Application.{key}: host binding not implemented"))
            }),
            (Value::Host(super::host::Handle::Rows(rows)), "_Area") => Ok(rows
                .borrow()
                .area
                .map(|n| Value::numeric(n as f64))
                .unwrap_or(Value::Null)),
            (Value::Host(super::host::Handle::Rows(rows)), "FreeTextStatistic") => {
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
            (Value::Host(h), _) => Ok(Value::HostMethod(h, key)),
            (Value::Object(o), "At") if !o.borrow().contains_key("At") => {
                Ok(Value::Native("At".into()))
            }
            (Value::Array(o) | Value::Arguments(o), _) => Ok(o.borrow().get(&key).cloned().unwrap_or(Value::Null)),
            (Value::Native(n), "Config") if n == "Application" => Ok(Value::ReadOnlyObject(
                self.config
                    .clone()
                    .ok_or("Application configuration unavailable")?,
            )),
            (Value::Native(n), _) if n == "Application" => {
                Err(format!("Application.{key}: host binding not implemented").into())
            }
            (Value::ReadOnlyObject(o), _) => {
                if key=="At" && self.settings_edit.is_some() && self.settings_paths().iter().any(|p|Rc::ptr_eq(p,&o)) {
                    return Ok(Value::Native("settings.At".into()));
                }
                match o.borrow().get(&key).cloned().unwrap_or(Value::Null) {
                    Value::ReadStream(stream)
                        if key == "Text" && o.borrow().contains_key("\0fonts") =>
                    {
                        // Native TextObject.Text opens a new reader. A probe such
                        // as checkEmptyRow must not consume a later header render.
                        let source = stream.borrow();
                        let value = InputStream::value(&source.data);
                        if let Value::ReadStream(copy) = &value {
                            copy.borrow_mut().encoded_extra = source.encoded_extra;
                        }
                        Ok(value)
                    }
                    Value::Unavailable(e) => Err(e.into()),
                    v => Ok(v),
                }
            }
            (Value::Object(o), _) => {
                // Plain native Object reserves these class/method properties,
                // including on KJSON results and after attempted assignments.
                // User-defined instances retain their explicit prototype chain.
                if matches!(key.as_str(), "constructor" | "prototype" | "valueOf") {
                    let fields = o.borrow();
                    if !fields.contains_key("\0constructor") && !fields.contains_key("\0prototype")
                        && !fields.contains_key("\0typename") && !fields.contains_key("\0packing") {
                        return Ok(Value::Native(if key == "valueOf" { "Object.valueOf" } else { "Object" }.into()));
                    }
                }
                if let Some(value) = Self::property(&o, &key)? {
                    return Ok(value);
                }
                if o.borrow().contains_key("\0json") || o.borrow().contains_key("\0packing") {
                    return Ok(Value::Null);
                }
                if o.borrow().len() >= 10000 {
                    return Err("KS object member limit".into());
                }
                // A missing read does not create an enumerable property (K5.3).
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
            (Value::String(s), "length") => Ok(Value::numeric(s.chars().count() as f64)),
            (v @ (Value::Number(_) | Value::Bool(_)), "toString") => {
                Ok(Value::StringMethod(v.text(), key))
            }
            (Value::String(_) | Value::Number(_) | Value::Bool(_), _) => Ok(Value::Null),
            (value, _) => Err(format!(
                "unsupported KS member {key} on {:?}",
                std::mem::discriminant(&value)
            )
            .into()),
        }
    }
    fn delete_member(&mut self, base: Value, key: String) -> Result<Value, Fault> {
        let properties = base.document_properties();
        let tracked = match &base { Value::Object(o) | Value::Array(o) | Value::Document(_, _, o) => Some(o), Value::Function(f)=>Some(&f.properties), _ => properties.as_ref() };
        let mutation = shared_graph::Mutation::begin(tracked, Some(&key))?;
        match base {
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
                o.borrow_mut().remove(&key);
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
        mutation.finish(Ok(Value::Bool(true)))
    }
    fn member_for_call(&self, base: Value, key: String) -> Result<Value, Fault> {
        if let Value::Scalar(scalar) = &base {
            return if key == "toString" && !matches!(**scalar, boxed_scalar::Scalar::NotANumber) {
                Ok(Value::Native("scalar.toString".into()))
            } else { Err(Fault::api(7010, "Unknown method")) };
        }
        match &base {
            Value::Native(n) if n == "Math" => return Ok(Value::Native(format!("Math.{key}"))),
            Value::Array(o) if matches!(key.as_str(), "push" | "unshift" | "pop" | "join" | "sort" | "search" | "concat" | "Remove" | "Delete" | "toString" | "splice" | "slice" | "shift" | "reverse") => return Ok(Value::ArrayMethod(o.clone(), key)),
            Value::Xml(v) => return xml_ole::member_for_call(v,&key),
            Value::List(v) if matches!(key.as_str(), "AddCondition" | "Add" | "Find" | "AddEmptyCondition" | "Delete" | "IsInArray" | "CRC" | "NumDocByOrder") => return Ok(Value::ListMethod(v.clone(),key)),
            Value::Css(v) if matches!(key.as_str(),"insertRule"|"deleteRule") => return Ok(Value::CssMethod(v.clone(),key)),
            Value::CssRules(_,v) if key=="item" => return Ok(Value::CssMethod(v.clone(),key)),
            _=>{}
        }
        if let Value::Signal(signal) = &base {
            if matches!(key.as_str(), "SwitchOn" | "SwitchOff" | "Wait" | "InfiniteWait") {
                return Ok(Value::SignalMethod(signal.clone(), key));
            }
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
            if matches!(key.as_str(), "match" | "replace" | "split" | "charAt" | "substring"
                | "indexOf" | "lastIndexOf" | "trim" | "toLowerCase" | "toUpperCase"
                | "toString" | "localeCompare" | "isDigit") {
                return Ok(Value::StringMethod(text.to_string(), key));
            }
        }
        self.member(base, key)
    }
    fn binary_values(&mut self, op: &str, x: Value, y: Value) -> Result<Value, Fault> {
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
                let a = match &x { Value::Decimal(d) => *d, _ => decimal::Decimal::parse(&x.text())? };
                let b = match &y { Value::Decimal(d) => *d, _ => decimal::Decimal::parse(&y.text())? };
                if ["<", ">", "<=", ">=", "==", "!="].contains(&op) {
                    let c = a.cmp(b)?;
                    return Ok(Value::Bool(match op {
                        "<" => c.is_lt(),
                        ">" => c.is_gt(),
                        "<=" => !c.is_gt(),
                        ">=" => !c.is_lt(),
                        "==" => c.is_eq(),
                        _ => !c.is_eq(),
                    }));
                }
                return Ok(Value::Decimal(a.op(op, b)?));
            }
        }
        if let Some(result) = null_arithmetic(op, &x, &y) {
            return result;
        }
        if matches!(op, "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | ">>>")
            && !(op == "+" && (matches!(x, Value::String(_) | Value::Bool(_)) || matches!(y, Value::String(_) | Value::Bool(_)))) {
            return x.arithmetic_number()?.arithmetic(op, y.arithmetic_number()?)
                .map(Value::Number).map_err(|e| if e=="Division by zero" { Fault::api(7013, "") } else { Fault::Script(Value::ScriptException(e.into())) });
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
                if let Value::Native(name) = &y {
                    // 5.3 instanceOf tests script prototypes, not the host
                    // object's Rust/native class. Array/Date/Number/String
                    // instances do not acquire a script prototype this way.
                    return match name.as_str() {
                        "Object" => Ok(Value::Bool(matches!(&x, Value::Object(o)
                            if !o.borrow().contains_key("\0prototype")))),
                        "Array" | "Date" | "Number" | "String" | "Boolean" => Ok(Value::Bool(false)),
                        _ => Err("instanceof requires a constructor".into()),
                    };
                }
                let Value::Function(constructor) = y else {
                    return Err("instanceof requires a constructor".into());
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
                Value::Signal(_) => Ok(Value::Bool(matches!(x.text().as_str(), "SwitchOn" | "SwitchOff" | "Wait" | "InfiniteWait"))),
                v if v.document_properties().is_some() => Ok(Value::Bool(
                    document_instance::builtin(&x.text()) || v.document_properties().unwrap().borrow().contains_key(&x.text()))),
                Value::Object(o) => {
                    Ok(Value::Bool(Self::property(&o, &x.text())?.is_some()))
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
                Value::ReadOnlyObject(o)
                | Value::Database(o)
                | Value::Application(o) => {
                    Ok(Value::Bool(o.borrow().contains_key(&x.text())))
                }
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
                let text = x.text() + &y.text();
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
                Ok(Value::Regex(re))
            }
            Expr::String(s) => Ok(Value::String(s.clone().into())),
            Expr::Number(n) => Ok(Value::Number(*n)),
            Expr::Name(n) => self.get(n),
            Expr::Function(name, a, b, locals) => Ok(self.function(name.clone(), a.clone(), b.clone(), true, *locals)),
            Expr::Object(fields) => {
                if fields.len() > 10000 {
                    return Err("KS object member limit".into());
                }
                let mut map = HashMap::new();
                for (k, e) in fields {
                    map.insert(k.clone(), self.eval(e)?);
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
                            "OLEobject" | "SynchronousOLEobject" => {
                                let values = args.iter().map(|a| self.eval(a)).collect::<Result<Vec<_>, _>>()?;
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
                            "FilePath" => {
                                if args.len() > 1 {
                                    return Err("FilePath expects a path".into());
                                }
                                let value = if args.is_empty() {
                                    Value::String(String::new().into())
                                } else {
                                    self.eval(&args[0])?
                                };
                                let value = if matches!(value, Value::Null) {
                                    Value::String(String::new().into())
                                } else {
                                    value
                                };
                                if !matches!(value, Value::String(_) | Value::FilePath(_) | Value::Number(_) | Value::Bool(_)) {
                                    return Err("FilePath requires a string or FilePath".into());
                                }
                                let text = super::path::script_path(&value.text());
                                if text.contains('\0') {
                                    return Err("FilePath contains NUL".into());
                                }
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
                                    [Value::String(s)] => super::date::Date::from_text(s)
                                        .map_err(|e| Fault::Script(Value::String(e.into())))?,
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
                                if args.len() != 1 {
                                    return Err("Signal expects one name".into());
                                }
                                let name = self.eval(&args[0])?.text();
                                if self.replica_startup {
                                    if name.is_empty() || name.len() > 1024 || name.contains('\0') {
                                        return Err("invalid Signal name".into());
                                    }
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
                                return self.make_form(values);
                            }
                            "PackingVars" => {
                                let values = args.iter().map(|a|self.eval(a)).collect::<Result<Vec<_>,_>>()?;
                                return packing_vars::construct(&values);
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
                                        _ => {
                                            return Err(
                                                "List second argument must be DataBase".into()
                                            )
                                        }
                                    }
                                } else {
                                    0
                                };
                                let area = self.list_area(&area_value, scope)?;
                                return Ok(Value::List(Rc::new(super::shared_cell::LocalCell::new(
                                    record_list::RecordList {
                                        scope,
                                        area,
                                        order: None,
                                        conditions: Vec::new(),
                                        literal_substrings: Vec::new(),
                                        query_all: !args.is_empty(),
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
                                return Ok(Value::Decimal(decimal::Decimal::parse(&value)?));
                            }
                            "VirtualText" => {
                                if !args.is_empty() {
                                    return Err("VirtualText expects no arguments".into());
                                }
                                return Ok(InputStream::value(&[]));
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
                                if args.len() == 1 && self.document_write_allowed {
                                    if let Value::Database(db) = &value {
                                        return self.new_edit_document_in(Self::db_scope(db)?);
                                    }
                                }
                                if args.len() == 1
                                    && (matches!(value, Value::Database(_) | Value::Null)
                                        || matches!(value, Value::Number(n) if n == 0.0))
                                {
                                    if let Value::Database(db) = value { return self.new_edit_document_in(Self::db_scope(&db)?); }
                                    return self.new_edit_document_in(0);
                                }
                                let scope = if args.len() == 2 {
                                    match self.eval(&args[1])? {
                                        Value::Null => 0,
                                        Value::Database(o) => Self::db_scope(&o)?,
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
                                if self.documents.is_some() || self.dbhost.is_some() {
                                    self.document_metadata(oid as u32, scope)?;
                                }
                                return Ok(self.document(oid as u32, scope));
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
                                if !args.is_empty() {
                                    return Err("constructor arguments not yet implemented".into());
                                }
                                return Ok(Value::Object(Rc::new(RefCell::new(HashMap::new()))));
                            }
                            _ => {}
                        }
                    }
                    let constructor = self.eval(f)?;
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
                        if matches!(values.first(), Some(Value::Array(_) | Value::Object(_))) {
                            return Err(Fault::api(7002, "Type mismatch"));
                        }
                        return Ok(Value::String(values.first().map(Value::text).unwrap_or_default().into()));
                    }
                    if let Value::Function(f) = constructor {
                        let mut values = Vec::new();
                        for a in args {
                            values.push(self.eval(a)?);
                        }
                        let mut fields = HashMap::new();
                        if let Some(Value::Object(proto)) = f.properties.borrow().get("prototype") {
                            fields.insert("\0prototype".into(), Value::Object(proto.clone()));
                        }
                        fields.insert("\0constructor".into(), Value::Function(f.clone()));
                        if let Some(name) = f
                            .name
                            .clone()
                            .or_else(|| f.properties.borrow().get("\0name").map(Value::text))
                        {
                            fields.insert("\0typename".into(), Value::String(name.into()));
                        }
                        let object = Value::Object(Rc::new(RefCell::new(fields)));
                        let result =
                            self.invoke(f, values, Some(object.clone()), "constructor".into())?;
                        return Ok(
                            if matches!(
                                result,
                                Value::Object(_) | Value::Array(_) | Value::Function(_)
                            ) {
                                result
                            } else {
                                object
                            },
                        );
                    }
                    return Err(format!("constructor not implemented: {f:?}").into());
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
                    let key = self.eval(key)?;
                    if Self::invalid_array_delete(&base, &key) { return Err(boxed_scalar::mismatch()); }
                    let key = Self::property_key(&base, key);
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
                            let key = Self::property_key(&base, self.eval(key)?);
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
                if let Value::Scalar(scalar) = &v {
                    if op == "+" { return Ok(v); }
                    if op == "typeof" { return Ok(Value::String(scalar.kind().into())); }
                }
                if op == "typeof" {
                    if let Value::Native(name) = &v {
                        let kind = match name.as_str() {
                            "String" | "Number" | "Boolean" | "Array" | "Object" => Some("Class"),
                            "Math" => Some("Math"),
                            "parseInt" | "parseFloat" => Some("undefined"),
                            _ => None,
                        };
                        if let Some(kind) = kind { return Ok(Value::String(kind.into())); }
                    }
                    if matches!(v, Value::List(_)) { return Ok(Value::String("List".into())); }
                    if matches!(v, Value::HashedData(_)) { return Ok(Value::String("SynchronousOLEobject".into())); }
                    if matches!(v, Value::Xml(_)) { return Ok(Value::String("SynchronousOLEobject".into())); }
                    let field = match &v { Value::StoredField(f)=>Some(f.clone()), Value::WritableField(f)=>Some(std::sync::Arc::new(f.snapshot()?)), _=>None };
                    if field.is_some_and(|f|f.data().wire_type==5) {return Ok(Value::String("LinkField".into()));}
                    if matches!(v, Value::Host(super::host::Handle::Rows(_))) {
                        return Ok(Value::String("JDBCResult".into()));
                    }
                    if let Value::Object(object) = &v {
                        if let Some(Value::String(name)) = object.borrow().get("\0typename") {
                            return Ok(Value::String(name.clone()));
                        }
                    }
                }
                match op.as_str(){"~"=>Ok(Value::integer(!v.arithmetic_number()?.integer().ok_or_else(||Fault::Script(Value::ScriptException("Integer operand required".into())))?)),"!"=>Ok(Value::Bool(!v.truth())),"-"=>Ok(Value::Number(v.arithmetic_number()?.neg())),"+"=>Ok(Value::Number(v.arithmetic_number()?)),"typeof"=>Ok(Value::String(match v{Value::EditDocument(_)|Value::TempDocument(_)=>"Document",Value::WritableField(f)=>document_fields::field_type_name(f.kind()?),Value::StoredField(f)=>document_fields::field_type_name(f.data().wire_type),Value::RichField(_)|Value::TextField(_)=>"TextFld",Value::ReadStream(_)|Value::TextStream(_)|Value::RichStream(_)|Value::LogFile(_)|Value::File(_)|Value::HttpOutput=>"Stream",Value::Date(_)=>"Date",Value::Database(_)=>"DataBase",Value::Host(super::host::Handle::Rows(_))=>"JDBCResult",Value::Null=>"undefined",Value::ScriptException(_)|Value::ApiException(_,_)=>"Error",Value::FilePath(_)=>"FilePath",Value::String(_)=>"String",Value::Decimal(_)=>"LongDouble",Value::Number(_)=>"number",Value::Bool(_)=>"boolean",Value::Array(_)=>"Array",Value::Arguments(_)=>"Arguments",Value::Document(..)=>"Document",Value::Volume(_,_)=>"Volume",Value::Object(ref o) if matches!(&self.scopes[0].borrow()["this"],Value::Object(g) if Rc::ptr_eq(g,o))=>"BaseVirtualDir",Value::Object(_)=>"Object",Value::Function(..)=>"Function",_=>"Object"}.into())),_=>Err(format!("unsupported KS unary operator {op}").into())}
            }
            Expr::Binary(op, a, b) => {
                if op == "=" || matches!(op.as_str(), "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=" | ">>>=") {
                    // Resolve the destination once, before the RHS. In
                    // a[index++] += f(), both the index and f run only once.
                    let location = match a.as_ref() {
                        Expr::Name(_) => None,
                        Expr::Member(base, key) => {
                            let base = self.eval(base)?;
                            let key = Self::property_key(&base, self.eval(key)?);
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
                let key = self.eval(key)?;

                let base = self.eval(base)?;
                let key = Self::property_key(&base, key);
                self.member(base, key)
            }
            Expr::Call(f, args) => {
                let (f, receiver, label) = if let Expr::Member(base, key) = f.as_ref() {
                    let base = self.eval(base)?;
                    let key = Self::property_key(&base, self.eval(key)?);
                    let value = self.member_for_call(base.clone(), key.clone())?;
                    // Native KS dispatch tables (Classifier.modeFormList) keep
                    // the calling object's this when invoking an array item.
                    let receiver =
                        if matches!((&base, &value), (Value::Array(_) | Value::Document(..) | Value::EditDocument(_) | Value::TempDocument(_), Value::Function(_))) {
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
                match f {
                    Value::Function(f) => self.invoke(f, values, receiver, label),
                    f => self.call_host(f, values, receiver, label),
                }
            }
        }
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
        let tracked = match &f { Value::ArrayMethod(o, _) => Some(o), _ => properties.as_ref() };
        let mutation = shared_graph::Mutation::begin(tracked, None)?;
        if let Value::ArrayMethod(array, _) = &f { self.numeric_arrays.invalidate(array); }
        let result = self.call_host_inner(f, values, receiver, label);
        mutation.finish(result)
    }
    fn call_host_inner(
        &mut self, f: Value, values: Vec<Value>, receiver: Option<Value>, label: String,
    ) -> Result<Value, Fault> {
        let result = (|| {
        if let Some(Value::HashedData(object)) = &receiver {
            return hashed_data::call(object, &label, &values);
        }
        // A plain List has no cached alternative annotation. CRC zero selects
        // the same document name as the property form used by unsorted lists.
        if label == "Name" && matches!(receiver, Some(Value::Document(..)))
            && matches!(values.as_slice(), [Value::Number(n)] if *n==0.0) {
            return Ok(f);
        }
        match f {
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
                    if !values.is_empty() {
                        return Err("TextLength expects no arguments".into());
                    }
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
                        return Err(Fault::api(7002, "Signal.Wait expects integer seconds"));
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
                    return Ok(Value::Null);
                }
                let file = handle.as_mut().ok_or("file closed")?;
                if is_log && matches!(method.as_str(), "writeByte" | "Print" | "PrintS") {
                    file.seek(std::io::SeekFrom::End(0)).map_err(|e|e.to_string())?;
                }
                match method.as_str() {
                    "reset" if values.is_empty() => {
                        file.seek(std::io::SeekFrom::Start(0)).map_err(|e|e.to_string())?;
                        Ok(Value::Null)
                    }
                    "read" | "readLine" | "readByte" => file_access::WriteFile::read(file,&method,&values,utf8),
                    "writeByte" => {
                        let [value] = values.as_slice() else {
                            return Err("writeByte expects one byte".into());
                        };
                        let n = value.number()?;
                        if !n.is_finite() || n.fract() != 0.0 || !(-128.0..=255.0).contains(&n) {
                            return Err("writeByte range".into());
                        }
                        file.write_all(&[n as i16 as u8])
                            .map_err(|e| e.to_string())?;
                        Ok(Value::Null)
                    }
                    "lastModified" if values.is_empty() => {
                        let modified = file.metadata().and_then(|m| m.modified()).map_err(|e|e.to_string())?;
                        Ok(Value::numeric(modified.duration_since(std::time::UNIX_EPOCH).map_err(|e|e.to_string())?.as_millis() as f64))
                    }
                    "isDirectory" if values.is_empty() => Ok(Value::Bool(false)),
                    "length" => {
                        if !values.is_empty() {
                            return Err("length takes no arguments".into());
                        }
                        Ok(Value::numeric(
                            file.metadata().map_err(|e| e.to_string())?.len() as f64,
                        ))
                    }
                    "skip" => {
                        let [n] = values.as_slice() else {
                            return Err("skip expects a byte count".into());
                        };
                        let n = n.number()?;
                        if !n.is_finite()
                            || n < 0.0
                            || n.fract() != 0.0
                            || n > i64::MAX as f64
                        {
                            return Err("log seek limit".into());
                        }
                        file.seek(std::io::SeekFrom::Current(n as i64))
                            .map_err(|e| e.to_string())?;
                        Ok(Value::Null)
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
                    _ => Err(format!("log File.{method} is not implemented").into()),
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
                if method == "CreateKey" && self.initialize_settings_key(&values)? {
                    return Ok(Value::Null);
                }
                if self.statistics_cache_call(id, &method, &values)? {
                    return Ok(Value::Null);
                }
                if method == "SetValue" && self.initialize_startup_export_date(id, &values)? {
                    return Ok(Value::Null);
                }
                if method == "SetValue" && self.bras_export_date(id, &values)? {
                    return Ok(Value::Null);
                }
                if self.settings_edit.is_some() && matches!(method.as_str(),"CreateKey"|"SetValue"|"DeleteValue") {
                    let edit=self.settings_edit.as_mut().unwrap();
                    match method.as_str() {
                        "CreateKey"=>{
                            let [Value::String(path)]=values.as_slice() else{return Err("CreateKey expects an absolute path".into())};
                            edit.transaction.create_key(path)?;
                        }
                        "SetValue"=>{
                            let [Value::String(name),Value::Number(kind),value]=values.as_slice() else{return Err("SetValue expects name, type, value".into())};
                            let kind=match kind.as_f64() {1.0=>"REG_SZ",4.0=>"REG_DWORD",_=>return Err("Unsupported registry value type".into())};
                            edit.transaction.set(id,name,kind,Some(&value.text()))?;
                        }
                        _=>{
                            let [Value::String(name)]=values.as_slice() else{return Err("DeleteValue expects a name".into())};
                            edit.transaction.set(id,name,"REG_SZ",None)?;
                        }
                    }
                    self.registry=Some(edit.transaction.registry.clone());
                    return Ok(Value::Null);
                }
                let reg = self
                    .registry
                    .as_ref()
                    .ok_or("RegistryRoot is not configured")?;
                let entry_value = |e: &crate::db::registry::Entry| -> Result<Value, Fault> {
                    let current = if self.settings_edit.is_some(){e.value.clone()}else{e.current_value(self.data_root.as_deref(), id == reg.root)?};
                    Ok(Value::ReadOnlyObject(Rc::new(RefCell::new(HashMap::from(
                        [
                            ("NameVal".into(), Value::String(e.name.clone().into())),
                            (
                                "NameType".into(),
                                match e.kind.as_str() {
                                    "REG_SZ" => Value::numeric(1.0),
                                    "REG_DWORD" => Value::numeric(4.0),
                                    _ => Value::Unavailable(format!(
                                        "unsupported registry type {}",
                                        e.kind
                                    )),
                                },
                            ),
                            ("Value".into(), Value::String(current.into())),
                        ],
                    )))))
                };
                match method.as_str() {
                    "OpenKey" | "CreateKey" => {
                        let [Value::String(path)] = values.as_slice() else {
                            return Err("registry key method expects one absolute path".into());
                        };
                        let key = reg.open(path)?;
                        if method == "CreateKey" {
                            if key.is_none() {
                                return Err(format!("RegistryRoot.CreateKey would write {path}; persistent registry writes are not implemented").into());
                            }
                            return Ok(Value::Null);
                        }
                        Ok(key.map(Value::RegistryKey).unwrap_or(Value::Null))
                    }
                    "EnumKey" | "EnumValue" => {
                        let [Value::Number(n)] = values.as_slice() else {
                            return Err("registry enumeration expects one index".into());
                        };
                        if !n.is_finite() || *n < 0.0 || n.fract() != 0.0 || *n > u32::MAX as f64 {
                            return Err("invalid registry index".into());
                        }
                        let key = reg.key(id)?;
                        Ok(if method == "EnumKey" {
                            key.children
                                .get(n.as_f64() as usize)
                                .map(|id| Value::RegistryKey(*id))
                                .unwrap_or(Value::Null)
                        } else {
                            key.values
                                .get(n.as_f64() as usize)
                                .map(entry_value)
                                .transpose()?
                                .unwrap_or(Value::Null)
                        })
                    }
                    "QueryValue" => {
                        let [Value::String(name)] = values.as_slice() else {
                            return Err("QueryValue expects one name".into());
                        };
                        Ok(reg
                            .query(id, name)?
                            .map(entry_value)
                            .transpose()?
                            .unwrap_or(Value::Null))
                    }
                    "SetValue" => {
                        let [Value::String(name), Value::Number(kind), value] = values.as_slice()
                        else {
                            return Err("SetValue expects name, type, value".into());
                        };
                        let kind = match kind.as_f64() as i32 {
                            1 if *kind == 1.0 => "REG_SZ",
                            4 if *kind == 4.0 => "REG_DWORD",
                            _ => return Err("unsupported registry value type".into()),
                        };
                        if let Some(old) = reg.query(id, name)? {
                            if old.kind == kind
                                && old.current_value(self.data_root.as_deref(), id == reg.root)?
                                    == value.text()
                            {
                                return Ok(Value::Null);
                            }
                            if self.registration_write_allowed
                                && id == reg.root
                                && crate::db::writer::counters::NAMES
                                    .iter()
                                    .any(|n| n.eq_ignore_ascii_case(name))
                                && old.kind == kind
                            {
                                let next = value.text();
                                if !next
                                    .parse::<u32>()
                                    .ok()
                                    .is_some_and(|n| (1..=i32::MAX as u32).contains(&n))
                                {
                                    return Err("Invalid registration counter value".into());
                                }
                                let root =
                                    self.data_root.as_deref().ok_or("Data directory missing")?;
                                let path = std::path::Path::new(root)
                                    .join("config.db4")
                                    .canonicalize()
                                    .map_err(|e| e.to_string())?;
                                let current = old.current_value(Some(root), true)?;
                                crate::db::writer::counters::save_values(
                                    &path,
                                    id,
                                    &[(old.oid, old.name.as_str(), current, next)],
                                )?;
                                return Ok(Value::Null);
                            }
                        }
                        Err(format!("RegistryRoot.SetValue({name}): value would change; persistent registry writes are not implemented").into())
                    }
                    "DeleteValue" | "DeleteKey" => Err(format!(
                        "RegistryRoot.{method}: persistent registry writes are not implemented"
                    )
                    .into()),
                    _ => Err(format!("RegistryRoot.{method} is not implemented").into()),
                }
            }
            Value::FileMethod(file, method) => {
                let path = &file.path;
                let meta = std::fs::metadata(path)
                    .map_err(|e| Fault::Script(Value::String(e.to_string().into())))?;
                match method.as_str() {
                    "lastModified" if values.is_empty() => {
                        let modified = meta.modified().map_err(|e|e.to_string())?;
                        Ok(Value::numeric(modified.duration_since(std::time::UNIX_EPOCH).map_err(|e|e.to_string())?.as_millis() as f64))
                    }
                    "copyTo" | "read" | "readByte" | "readLine" | "reset" | "skip" => {
                        if !meta.is_file() || meta.len() > crate::http_form::MAX_UPLOAD_BODY as u64
                        {
                            return Err("file stream size/type limit".into());
                        }
                        if file.stream()?.is_none() {
                            let Value::ReadStream(stream) = InputStream::value(
                                &std::fs::read(path)
                                    .map_err(|e| Fault::Script(Value::String(e.to_string().into())))?,
                            ) else {
                                unreachable!()
                            };
                            file.set("\0stream",Value::ReadStream(stream))?;
                        }
                        let stream = file.stream()?.unwrap();
                        stream.borrow_mut().charset = file.charset()?;
                        let input = Value::ReadStream(stream);
                        let f = self.member(input.clone(), method.clone())?;
                        self.call_host(f, values.clone(), Some(input), format!("File.{method}"))
                    }
                    "close" if values.is_empty() => {
                        if let Some(stream) = file.stream()?.as_ref() {
                            stream.borrow_mut().closed = true;
                        }
                        Ok(Value::Null)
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
                        let entries = super::file_list::list(&path, &mask, mode as u32).map_err(
                            |e| match e {
                                super::file_list::Error::Io(s) => Fault::Script(Value::String(s.into())),
                                super::file_list::Error::Limit(s) => Fault::Host(s),
                            },
                        )?;
                        let mut items = HashMap::new();
                        items.insert("length".into(), Value::numeric(entries.len() as f64));
                        for (i, e) in entries.into_iter().enumerate() {
                            items.insert(i.to_string(), Value::DirStat(e));
                        }
                        Ok(Value::Array(Rc::new(RefCell::new(items))))
                    }
                    "isDirectory" => {
                        if !values.is_empty() {
                            return Err("isDirectory takes no arguments".into());
                        }
                        Ok(Value::Bool(meta.is_dir()))
                    }
                    "length" => {
                        if !values.is_empty() {
                            return Err("length takes no arguments".into());
                        }
                        Ok(Value::numeric(meta.len() as f64))
                    }
                    _ => Err(
                        format!("File.{method} is not implemented for {}", path.display()).into(),
                    ),
                }
            }
            Value::PathMethod(path, method) => {
                let mut path = path.borrow_mut();
                match method.as_str() {
                    "GetTempDirectory" if values.is_empty() => {
                        *path = super::path::script_path(
                            &self.attachment_temp_base()?.to_string_lossy(),
                        );
                        if !path.ends_with('/') {
                            path.push('/');
                        }
                        Ok(Value::Null)
                    }
                    "MakeFullKodeksPath" => {
                        if values.len() > 1
                            || values.first().is_some_and(|v| !matches!(v, Value::Bool(_)))
                        {
                            return Err("MakeFullKodeksPath expects optional Boolean".into());
                        }
                        let empty = path.is_empty();
                        let p = std::path::Path::new(&*path);
                        if !p.is_absolute() {
                            let root = self
                                .data_root
                                .as_ref()
                                .ok_or("FilePath requires data root")?;
                            *path = super::path::script_path(
                                &std::path::Path::new(root).join(p).to_string_lossy(),
                            );
                        }
                        if empty && !path.ends_with('/') {
                            path.push('/');
                        }
                        Ok(Value::Null)
                    }
                    "IsWildcard" => {
                        if !values.is_empty() {
                            return Err("IsWildcard takes no arguments".into());
                        }
                        Ok(Value::Bool(path.contains('*') || path.contains('?')))
                    }
                    "toString" if values.is_empty() => Ok(Value::String(super::path::file_path_text(&path).into())),
                    "GetPath" | "GetName" => {
                        if !values.is_empty() {
                            return Err("FilePath getter takes no arguments".into());
                        }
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
                        if !values.is_empty() {
                            return Err("AddLastSlash takes no arguments".into());
                        }
                        if !path.is_empty() && !path.ends_with('/') {
                            path.push('/');
                        }
                        Ok(Value::Null)
                    }
                    "ChangeName" => {
                        if values.len() != 1 {
                            return Err("ChangeName takes one name".into());
                        }
                        let name = super::path::script_path(&values[0].text());
                        if name.contains('\0') {
                            return Err("ChangeName contains NUL".into());
                        }
                        let prefix = path.rfind('/').map(|n| n + 1).unwrap_or(0);
                        path.truncate(prefix);
                        path.push_str(&name);
                        Ok(Value::Null)
                    }
                    _ => Err(format!("FilePath.{method} is not implemented").into()),
                }
            }
            Value::DatabaseMethod(db, method) => {
                let scope = Self::db_scope(&db)?;
                if method == "FindAllValuesByAttribute" {
                    return self.list_attribute_values(scope, &values);
                }
                if method == "Remove" {
                    let [Value::Volume(owner, id)] = values.as_slice() else {
                        return Err(Fault::Script(Value::String(
                            "DataBase.Remove expects a Volume".into(),
                        )));
                    };
                    if *owner != scope {
                        return Err(Fault::Script(Value::String(
                            "Volume belongs to another DataBase".into(),
                        )));
                    }
                    self.dbhost
                        .as_ref()
                        .ok_or("Remove requires DataBase host")?
                        .borrow_mut()
                        .remove(scope, id.id)
                        .map_err(|s| Fault::Script(Value::String(s.into())))?;
                    return Ok(Value::Null);
                }
                if method != "Open" {
                    return Err(format!("DataBase.{method} is not implemented").into());
                }
                if values.is_empty() || values.len() > 5 {
                    return Err("Base.Open expects a path and up to four Boolean flags".into());
                }
                if !matches!(values[0], Value::String(_) | Value::FilePath(_) | Value::Volume(_, _)) {
                    return Err("Base.Open requires string, FilePath or Volume".into());
                }
                let path = values[0].text();
                let flags = values[1..]
                    .iter()
                    .map(|v| match v {
                        Value::Bool(b) => Ok(*b),
                        _ => Err("Base.Open flags must be Boolean"),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let map_err = |e| match e {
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
                Ok(Self::database(&schema, scope))
            }
            Value::ArrayMethod(o, name) if name == "Remove" || name == "Delete" => {
                self.numeric_arrays.invalidate(&o);
                if values.len() != 1 {
                    return Err(format!("Array.{name} expects index").into());
                }
                let n = values[0].number()?;
                let mut a = o.borrow_mut();
                let len = a.get("length").ok_or("array length missing")?.number()? as usize;
                if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n as usize >= len {
                    return Err(format!("Array.{name} index outside array").into());
                }
                let removed = a.remove(&(n as usize).to_string()).unwrap_or(Value::Null);
                // A registry may use OIDs as sparse array indices. Shift only
                // present elements rather than iterating hundreds of millions
                // of holes, preserving non-index properties.
                let shifted = a
                    .iter()
                    .filter_map(|(key, value)| {
                        let i = array_index(key, len)?;
                        (i > n as usize).then(|| (key.clone(), i - 1, value.clone()))
                    })
                    .collect::<Vec<_>>();
                for (key, _, _) in &shifted {
                    a.remove(key);
                }
                for (_, i, value) in shifted {
                    a.insert(i.to_string(), value);
                }
                a.remove(&(len - 1).to_string());
                a.insert("length".into(), Value::numeric((len - 1) as f64));
                // KS Delete is also used as pop by mp_CMtArray. Keep the
                // existing Remove result while returning Delete's removed item.
                Ok(if name == "Delete" {
                    removed
                } else {
                    Value::Null
                })
            }
            Value::ArrayMethod(o, name) if name == "search" => self.array_search(o, values.clone()),
            Value::ArrayMethod(o, name) if matches!(name.as_str(), "splice" | "slice" | "shift" | "reverse") => self.array_mutation(o, &name, &values),
            Value::ArrayMethod(o, name) if name == "concat" => {
                let mut items = Vec::new();
                for value in std::iter::once(Value::Array(o)).chain(values.iter().cloned()) {
                    if let Value::Array(array) = value {
                        let a = array.borrow();
                        let len = a["length"].number()? as usize;
                        if len > u32::MAX as usize - items.len() {
                            return Err("KS concat array limit".into());
                        }
                        for i in 0..len {
                            items.push(a.get(&i.to_string()).cloned().unwrap_or(Value::Null));
                        }
                    } else {
                        if items.len() >= u32::MAX as usize {
                            return Err("KS concat array limit".into());
                        }
                        items.push(value);
                    }
                }
                let len = items.len();
                let mut map: HashMap<_, _> = items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (i.to_string(), v))
                    .collect();
                map.insert("length".into(), Value::numeric(len as f64));
                Ok(Value::Array(Rc::new(RefCell::new(map))))
            }
            Value::ArrayMethod(o, name) if name == "sort" => {
                if values.len() > 1 {
                    return Err("sort expects at most one comparator".into());
                }
                let comparator = match values.first() {
                    None => None,
                    Some(Value::Function(f)) => Some(f.clone()),
                    _ => return Err(Fault::api(7002, "sort comparator must be a function")),
                };
                let len = o
                    .borrow()
                    .get("length")
                    .ok_or("array length missing")?
                    .number()? as usize;
                let mut items = (0..len)
                    .map(|i| {
                        o.borrow()
                            .get(&i.to_string())
                            .cloned()
                            .unwrap_or(Value::Null)
                    })
                    .collect::<Vec<_>>();
                // Native splits at n/2 before merging. The default comparator
                // compares Integer pairs only; other pairs choose the right
                // element. A bottom-up merge changes mixed-array results.
                let mut ranges = vec![(0, len, false)];
                while let Some((start, end, merge)) = ranges.pop() {
                    if end - start < 2 { continue; }
                    let mid = start + (end - start) / 2;
                    if !merge {
                        ranges.push((start, end, true));
                        ranges.push((mid, end, false));
                        ranges.push((start, mid, false));
                        continue;
                    }
                    {
                        let old = items[start..end].to_vec();
                        let (mut a, mut b) = (start, mid);
                        for target in start..end {
                            self.tick()?;
                            let left = if b == end {
                                true
                            } else if a == mid {
                                false
                            } else if let Some(f) = &comparator {
                                let n = self
                                    .invoke(
                                        f.clone(),
                                        vec![old[a-start].clone(), old[b-start].clone()],
                                        None,
                                        "Array.sort comparator".into(),
                                    )?
                                    .number()?;
                                n.is_nan() || n <= 0.0
                            } else {
                                match (&old[a-start], &old[b-start]) {
                                    (Value::Number(Number::Integer(a)), Value::Number(Number::Integer(b))) => a <= b,
                                    _ => false,
                                }
                            };
                            if left {
                                items[target] = old[a-start].clone();
                                a += 1;
                            } else {
                                items[target] = old[b-start].clone();
                                b += 1;
                            }
                        }
                    }
                }
                {
                    self.numeric_arrays.invalidate(&o);
                    let mut map = o.borrow_mut();
                    for (i, v) in items.into_iter().enumerate() {
                        map.insert(i.to_string(), v);
                    }
                }
                Ok(Value::Array(o))
            }
            Value::ArrayMethod(o, name) => {
                let mut map = o.borrow_mut();
                let len = map.get("length").unwrap().number()? as usize;
                match name.as_str() {
                    "toString" if values.is_empty() => Ok(Value::Null),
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
                        if !values.is_empty() {
                            return Err("pop takes no arguments".into());
                        }
                        if len == 0 {
                            return Ok(Value::Null);
                        }
                        let v = map.remove(&(len - 1).to_string()).unwrap_or(Value::Null);
                        map.insert("length".into(), Value::numeric((len - 1) as f64));
                        Ok(v)
                    }
                    "join" => {
                        if values.len() > 1 {
                            return Err("join takes at most one separator".into());
                        }
                        // KS defaults to an empty separator (e.g. the native
                        // exchange filename joins court-number fragments).
                        let sep = values.first().map(Value::text).unwrap_or_default();
                        let mut out = String::new();
                        let mut present = map
                            .iter()
                            .filter_map(|(key, value)| array_index(key, len).map(|i| (i, value)))
                            .collect::<Vec<_>>();
                        present.sort_unstable_by_key(|(i, _)| *i);
                        let mut separators = 0;
                        for (i, value) in present {
                            self.tick()?;
                            let item = value.text();
                            let gap = i - separators;
                            let extra = gap
                                .checked_mul(sep.len())
                                .and_then(|n| n.checked_add(item.len()))
                                .ok_or("KS string length overflow")?;
                            if out
                                .len()
                                .checked_add(extra)
                                .filter(|n| *n <= 4 * 1024 * 1024)
                                .is_none()
                            {
                                return Err("KS string limit".into());
                            }
                            if !sep.is_empty() {
                                out.push_str(&sep.repeat(gap));
                            }
                            out.push_str(&item);
                            separators = i;
                        }
                        let tail = len.saturating_sub(1).saturating_sub(separators);
                        let extra = tail
                            .checked_mul(sep.len())
                            .ok_or("KS string length overflow")?;
                        if out
                            .len()
                            .checked_add(extra)
                            .filter(|n| *n <= 4 * 1024 * 1024)
                            .is_none()
                        {
                            return Err("KS string limit".into());
                        }
                        if !sep.is_empty() {
                            out.push_str(&sep.repeat(tail));
                        }
                        Ok(Value::String(out.into()))
                    }
                    _ => unreachable!(),
                }
            }
            Value::StringMethod(s, name) => {
                let chars: Vec<_> = s.chars().collect();
                let num = |i: usize, default: usize| -> Result<usize, Fault> {
                    values.get(i).map(boxed_scalar::host_integer).transpose()
                        .map(|n| n.map_or(default, |n| n as u32 as usize))
                };
                match name.as_str() {
                    "toString" => {
                        if !values.is_empty() {
                            return Err("toString arguments not implemented".into());
                        }
                        Ok(Value::String(s.into()))
                    }
                    "replace" => {
                        if !(1..=2).contains(&values.len()) {
                            return Err("String.replace expects pattern[, replacement]".into());
                        }
                        let Value::String(needle) = &values[0] else {
                            return Err("String.replace requires a literal pattern".into());
                        };
                        let replacement = values.get(1).map(Value::text).unwrap_or_default();
                        let (needle, replacement) = (needle.as_ref(), replacement.as_str());
                        if needle.is_empty() {
                            return Err("String.replace empty pattern is not implemented".into());
                        }
                        let count = s.matches(needle).count();
                        let size = s
                            .len()
                            .checked_sub(count * needle.len())
                            .and_then(|n| {
                                replacement
                                    .len()
                                    .checked_mul(count)
                                    .and_then(|extra| n.checked_add(extra))
                            })
                            .filter(|n| *n <= 4 * 1024 * 1024)
                            .ok_or("KS string limit")?;
                        let mut out = String::with_capacity(size);
                        let mut end = 0;
                        for (i, _) in s.match_indices(needle) {
                            self.tick()?;
                            out.push_str(&s[end..i]);
                            out.push_str(replacement);
                            end = i + needle.len();
                        }
                        out.push_str(&s[end..]);
                        Ok(Value::String(out.into()))
                    }
                    "match" => {
                        if values.len() != 1 {
                            return Err("String.match requires one pattern".into());
                        }
                        let regex = if let Value::Regex(re) = &values[0] {
                            re.clone()
                        } else {
                            let pattern = values[0].text();
                            if pattern.len() > 16384 {
                                return Err("regex pattern limit".into());
                            }
                            regex::RegexBuilder::new(&legacy_regex_pattern(&pattern))
                                .size_limit(1024 * 1024)
                                .dfa_size_limit(1024 * 1024)
                                .build()
                                .map_err(|e| format!("unsupported regex: {e}"))?
                        };
                        let Some(captures) = regex.captures(&s) else {
                            return Ok(Value::Null);
                        };
                        // KS indexes captured groups from zero; it does not prepend the full match.
                        let mut map = HashMap::new();
                        let count = captures.len().saturating_sub(1);
                        for i in 0..count {
                            map.insert(
                                i.to_string(),
                                captures
                                    .get(i + 1)
                                    .map(|m| Value::String(m.as_str().into()))
                                    // Native optional captures are empty strings.
                                    // mp_CFsPath splits an absent path component.
                                    .unwrap_or_else(|| Value::String(String::new().into())),
                            );
                        }
                        map.insert("length".into(), Value::numeric(count as f64));
                        Ok(Value::Array(Rc::new(RefCell::new(map))))
                    }
                    "split" => {
                        // Native KS yields no items for an empty list. Calendar
                        // forms split an absent oidsofdays parameter before saving.
                        if s.is_empty() {
                            return Ok(Value::Array(Rc::new(RefCell::new(HashMap::from([(
                                "length".into(),
                                Value::numeric(0.0),
                            )])))));
                        }
                        // The /99 SQL formatter supplies an empty string as
                        // its optional second argument and reads the second part.
                        if values.len() > 1
                            && !matches!(values.as_slice(), [_, Value::String(s)] if s.is_empty())
                        {
                            return Err("unsupported KS split arguments".into());
                        }
                        let mut map = HashMap::new();
                        let mut count = 0;
                        let mut add = |part: String| -> Result<(), Fault> {
                            if count >= u32::MAX as usize {
                                return Err("KS split array limit".into());
                            }
                            map.insert(count.to_string(), Value::String(part.into()));
                            count += 1;
                            Ok(())
                        };
                        if let Some(Value::Regex(re)) = values.first() {
                            for part in re.split(&s) {
                                add(part.into())?;
                            }
                        } else if let Some(separator) = values.first() {
                            let sep = separator.text();
                            if let Some(pattern) = sep.strip_prefix('$').filter(|s| !s.is_empty()) {
                                if pattern.len() > 16384 {
                                    return Err("regex pattern limit".into());
                                }
                                let re = regex::RegexBuilder::new(&legacy_regex_pattern(pattern))
                                    .size_limit(1024 * 1024)
                                    .build()
                                    .map_err(|e| format!("unsupported split regex: {e}"))?;
                                for part in re.split(&s) {
                                    add(part.into())?;
                                }
                            } else if sep.is_empty() {
                                for ch in s.chars() {
                                    add(ch.to_string())?;
                                }
                            } else {
                                for part in s.split(&sep) {
                                    add(part.into())?;
                                }
                            }
                        } else {
                            add(s)?;
                        }
                        map.insert("length".into(), Value::numeric(count as f64));
                        Ok(Value::Array(Rc::new(RefCell::new(map))))
                    }
                    "charAt" => Ok(Value::String(
                        chars
                            .get(num(0, 0)?)
                            .map(char::to_string)
                            .unwrap_or_default().into(),
                    )),
                    "substring" => {
                        // KS uses integer DWORD positions, not JavaScript's
                        // clamped/sorted indices. Negative values wrap, and an
                        // end before the start produces an empty string.
                        let a = num(0, 0)?.min(chars.len());
                        let b = num(1, chars.len())?.min(chars.len());
                        Ok(Value::String(chars[a..b.max(a)].iter().collect::<String>().into()))
                    }
                    "isDigit" => {
                        if !values.is_empty() {
                            return Err("String.isDigit expects no arguments".into());
                        }
                        Ok(Value::Bool(
                            !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()),
                        ))
                    }
                    "trim" => Ok(Value::String(s.trim().into())),
                    "toLowerCase" => Ok(Value::String(s.to_lowercase().into())),
                    "toUpperCase" => Ok(Value::String(s.to_uppercase().into())),
                    "localeCompare" => {
                        if values.len() != 1 {
                            return Err("localeCompare requires one string".into());
                        }
                        Ok(Value::numeric(match comparison::cmp(&s, &values[0].text()) {
                            std::cmp::Ordering::Less => -1.0,
                            std::cmp::Ordering::Equal => 0.0,
                            std::cmp::Ordering::Greater => 1.0,
                        }))
                    }
                    "indexOf" | "lastIndexOf" => {
                        let needle = values.first().map(Value::text).unwrap_or_default();
                        let reverse = name == "lastIndexOf";
                        let position = num(1, if reverse { chars.len() } else { 0 })?;
                        let offset = if reverse { 0 } else { position.min(chars.len()) };
                        let limit = if reverse { position.min(chars.len()) } else { chars.len() };
                        let byte_at = |n: usize| {
                            if n == 0 { 0 } else if n == chars.len() { s.len() }
                            else { s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len()) }
                        };
                        let part = &s[byte_at(offset)..byte_at(limit)];
                        let at = if needle.is_empty() {
                            if !reverse || limit == chars.len() { Some(chars.len()) } else { None }
                        } else {
                            let found = if reverse { part.rfind(&needle) } else { part.find(&needle) };
                            found.map(|i| offset + part[..i].chars().count())
                        };
                        Ok(Value::integer(at.map(|i| i as i64).unwrap_or(-1)))
                    }
                    _ => Err(format!("unsupported string method {name}").into()),
                }
            }
            Value::DecimalMethod(d, method) => {
                let text = if method == "toString" && values.is_empty() {
                    d.ks_text()
                } else if method == "toFormattedString" && values.len() <= 4 {
                    // Native 006d3b10 -> 006d52c0: precision, explicit plus,
                    // buffer size, and decimal point even for precision zero.
                    let places = values
                        .first()
                        .map(Value::number)
                        .transpose()?
                        .unwrap_or(2.0);
                    if !(0.0..=28.0).contains(&places) || places.fract() != 0.0 {
                        return Err("invalid LongDouble decimal places".into());
                    }
                    let mut text = d.formatted(places as u32)?;
                    if values.get(1).is_some_and(Value::truth) && !text.starts_with('-') {
                        text.insert(0, '+');
                    }
                    if places == 0.0 && values.get(3).map_or(true, Value::truth) {
                        text.push('.');
                    }
                    let size = values
                        .get(2)
                        .filter(|v| !matches!(v, Value::Null))
                        .map(Value::number)
                        .transpose()?
                        .unwrap_or(62.0);
                    if !size.is_finite()
                        || size < 0.0
                        || size.fract() != 0.0
                        || text.len() > size.min(256.0) as usize
                    {
                        return Err("LongDouble output buffer too small".into());
                    }
                    text
                } else {
                    return Err(format!(
                        "unsupported LongDouble.{method}({})",
                        values
                            .iter()
                            .map(Value::text)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                    .into());
                };
                Ok(Value::String(text.into()))
            }
            Value::ReadStreamMethod(stream, method) => {
                if method=="close" && stream.borrow().native_memory {return Err(Fault::api(7010,"Object doesn't have '' method"));}
                if matches!(method.as_str(), "Print" | "PrintS" | "write") {
                    let bytes=values.iter().map(|value| {
                        let text=value.text();let (bytes,_,bad)=encoding_rs::WINDOWS_1251.encode(&text);
                        if bad {return Err(Fault::from("stream encoding"));} Ok(bytes.into_owned())
                    }).collect::<Result<Vec<_>,Fault>>()?;
                    let mut s=stream.borrow_mut();
                    if s.closed {return Err("stream closed".into());}
                    for bytes in bytes {s.insert_text(&bytes)?;}
                    return Ok(Value::Null);
                }
                if method == "copyTo" {
                    // Native copyTo transfers raw bytes, including CR/LF, even
                    // when the source has escapeStr/Escape set by /99 SQL KS.
                    if let [Value::LogFile(file)] = values.as_slice() {
                        use std::io::Write;
                        let _guard = file.lock_log()?;
                        let mut source = stream.borrow_mut();
                        if source.closed {
                            return Err("stream closed".into());
                        }
                        let mut handle = file.file.borrow_mut();
                        let file = handle.as_mut().ok_or("file closed")?;
                        file.write_all(&source.data[source.position..])
                            .and_then(|_| file.sync_all())
                            .map_err(|e| e.to_string())?;
                        source.position = source.data.len();
                        return Ok(Value::Null);
                    }
                    if let [Value::ReadStream(target)] = values.as_slice() {
                        InputStream::copy_to(&stream,target)?;
                        return Ok(Value::Null);
                    }
                    if !matches!(values.as_slice(), [Value::HttpOutput]) {
                        return Err("copyTo expects a stream or Output".into());
                    }
                    let mut s = stream.borrow_mut();
                    if s.closed {
                        return Err("stream closed".into());
                    }
                    let (prefix, _, bad) = encoding_rs::WINDOWS_1251.encode(&self.output);
                    if bad {
                        return Err("output cannot be encoded as Windows-1251".into());
                    }
                    let size = self.binary_output.as_ref().map_or(0, Vec::len)
                        + prefix.len()
                        + s.data.len()
                        - s.position;
                    if size > crate::http_form::MAX_UPLOAD_BODY {
                        return Err("binary output size limit".into());
                    }
                    let bytes = self.binary_output.get_or_insert_with(Vec::new);
                    bytes.extend_from_slice(&prefix);
                    bytes.extend_from_slice(&s.data[s.position..]);
                    self.output.clear();
                    s.position = s.data.len();
                    return Ok(Value::Null);
                }
                if method == "readByte" {
                    if !values.is_empty() {
                        return Err("readByte expects no arguments".into());
                    }
                    let mut s = stream.borrow_mut();
                    if s.closed {
                        return Err("stream closed".into());
                    }
                    let b = s.data.get(s.position).copied();
                    s.copied_write_end = None;
                    if b.is_some() {
                        s.position += 1;
                    }
                    return Ok(Value::numeric(b.map(|b| b as f64).unwrap_or(-1.0)));
                }
                let mut s = stream.borrow_mut();
                if s.closed {
                    return Err("stream closed".into());
                }
                match method.as_str() {
                    "skip" => {
                        let [count] = values.as_slice() else {
                            return Err("skip expects a byte count".into());
                        };
                        let n = count.number()?;
                        if !n.is_finite()
                            || n < 0.0
                            || n.fract() != 0.0
                            || n > 16.0 * 1024.0 * 1024.0
                        {
                            return Err("stream skip limit".into());
                        }
                        // Stored text length includes encoding markers. Seeking
                        // that length advances to the end of the decoded stream.
                        s.position = s.position.saturating_add(n as usize).min(s.data.len());
                        s.copied_write_end = None;
                        Ok(Value::Null)
                    }
                    "readLine" => {
                        if !values.is_empty() {
                            return Err("readLine expects no arguments".into());
                        }
                        s.copied_write_end = None;
                        if s.position >= s.data.len() {
                            return Ok(Value::Null);
                        }
                        let end = s.data[s.position..]
                            .iter()
                            .position(|b| *b == 10)
                            .map(|n| s.position + n)
                            .unwrap_or(s.data.len());
                        let mut line_end = end;
                        if line_end > s.position && s.data[line_end - 1] == 13 {
                            line_end -= 1;
                        }
                        let bytes = &s.data[s.position..line_end];
                        let text = if s.charset == "utf-8" {
                            std::str::from_utf8(bytes)
                                .map_err(|_| "invalid UTF-8 stream")?
                                .to_owned()
                        } else {
                            crate::db::decode(bytes)
                        };
                        s.position = (end + 1).min(s.data.len());
                        Ok(Value::String(text.into()))
                    }
                    "read" => {
                        let [count] = values.as_slice() else {
                            return Err("read requires a byte count".into());
                        };
                        let n = count.number()?;
                        if !n.is_finite()
                            || n < 0.0
                            || n.fract() != 0.0
                            || n > 16.0 * 1024.0 * 1024.0
                        {
                            return Err("invalid stream read size".into());
                        }
                        let end = (s.position + n as usize).min(s.data.len());
                        s.copied_write_end = None;
                        let bytes = &s.data[s.position..end];
                        let text = if s.charset == "utf-8" {
                            std::str::from_utf8(bytes)
                                .map_err(|_| "invalid UTF-8 stream")?
                                .to_string()
                        } else {
                            crate::db::decode(bytes)
                        };
                        s.position = end;
                        Ok(Value::String(text.into()))
                    }
                    "reset" if values.is_empty() => {
                        s.position = 0;
                        s.copied_write_end = None;
                        Ok(Value::Null)
                    }
                    "close" if values.is_empty() => {
                        s.closed = true;
                        s.copied_write_end = None;
                        s.data.clear();
                        s.encoded_extra = 0;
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
            Value::FieldMethod(t, _) => {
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
                    let text = values.first().map(Value::text).unwrap_or_default();
                    let date = super::date::Date::from_text(&text)
                        .map_err(|_| Fault::api(787, text))?;
                    return Ok(Value::real(date.millis));
                }
                if method == "toString" && values.is_empty() {
                    let date = d.borrow();
                    date.get("getFullYear")?;
                    let [year, month, day, ..] = date.parts();
                    Ok(Value::String(format!(
                        "{day:02}.{:02}.{year:04}",
                        month + 1
                    ).into()))
                } else if method == "toGMTString" || method == "toUTCString" {
                    if !values.is_empty() {
                        return Err("Date formatter expects no arguments".into());
                    }
                    Ok(Value::String(d.borrow().gmt_string()?.into()))
                } else if method.starts_with("set") {
                    let component = method.strip_prefix("setUTC")
                        .or_else(|| method.strip_prefix("set"));
                    if !matches!(component, Some("Time" | "FullYear" | "Month" | "Date"
                        | "Hours" | "Minutes" | "Seconds" | "Milliseconds")) {
                        return Err(format!("Date.{method} not implemented").into());
                    }
                    // Stored KS catches invalid optional Word dates in DocAttr.
                    // Validation errors belong to that script's try/catch;
                    // missing host bindings must still fail explicitly.
                    let nums = values
                        .iter()
                        .map(Value::number)
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| Fault::Script(Value::String(e.into())))?;
                    d.borrow_mut().set(&method, &nums)
                        .map_err(|e| Fault::Script(Value::String(e.into())))?;
                    Ok(if method.starts_with("setUTC") { Value::integer(0) } else { Value::Date(d) })
                } else {
                    if !values.is_empty() {
                        return Err("Date getter expects no arguments".into());
                    }
                    let n = d.borrow().get(&method)?;
                    Ok(if method == "getTime" {
                        Value::real(n)
                    } else { Value::numeric(n) })
                }
            }
            Value::DocumentMethod(oid, scope, method, props) => {
                if !matches!(method.as_str(), "Delete" | "SaveTo" | "TextLength") &&
                    (props.borrow().contains_key("\0read_draft") || matches!(method.as_str(),
                        "Lock" | "Unlock" | "Write" | "NewField" | "DeleteField" | "Compile" | "TestRead")) {
                    let draft = self.stored_draft(oid, scope, props)?;
                    return self.edit_call(draft, &method, &values);
                }
                if method == "SaveTo" {
                    let [Value::LogFile(file)] = values.as_slice() else {
                        return Err("Document.SaveTo expects an archive File".into());
                    };
                    use std::io::Write;
                    let draft = props.borrow().get("\0read_draft").cloned();
                    let record = if let Some(Value::EditDocument(d)) = draft {
                        d.borrow().record()
                    } else { self.read_document(oid, scope)? };
                    let mut bytes = oid.to_le_bytes().to_vec();
                    bytes.extend(crate::db::writer::encode_record(&record)?);
                    let _guard = file.lock_log()?;
                    let mut handle = file.file.borrow_mut();
                    let file = handle.as_mut().ok_or("file closed")?;
                    file.write_all(&bytes)
                        .and_then(|_| file.sync_all())
                        .map_err(|e| e.to_string())?;
                    return Ok(Value::Null);
                }
                if method == "Delete" {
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
                    if self.document_edits.borrow().contains_key(&(scope, oid)) {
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
                if method == "\0abstract" {
                    if !values.is_empty() {
                        return Err("FormDoc.abstract expects no arguments".into());
                    }
                    let html = self.abstract_html(oid, scope)?;
                    return Ok(Value::RichField(Rc::new(RefCell::new(
                        form_doc::RichText {
                            report: false,
                            shared: None,
                            parts: vec![Rc::new(RefCell::new(HashMap::from([(
                                "\0html".into(),
                                Value::String(html.into()),
                            )])))],
                        },
                    ))));
                }
                if method == "TextLength" {
                    let draft = props.borrow().get("\0read_draft").cloned();
                    let record = if let Some(Value::EditDocument(d)) = draft {
                        d.borrow().record()
                    } else { self.read_document(oid, scope)? };
                    return Ok(Value::numeric(
                        record
                            .fields
                            .iter()
                            .filter(|f| f.wire_type == 4)
                            .map(|f| crate::document::bytes(f).map(|b| b.len()).unwrap_or(0))
                            .sum::<usize>() as f64,
                    ));
                }
                if method == "Attr" {
                    return self.document_attr(oid, scope, &values);
                }
                if method == "Next" {
                    return self.document_next(oid, scope, &values);
                }
                if method != "Execute" || !(1..=2).contains(&values.len()) {
                    return Err("expected Document.Execute(attribute[, context])".into());
                }
                let attr = match &values[0] {
                    Value::String(name) => {
                        if let Some(host) = &self.dbhost {
                            host.borrow().attribute(scope, oid, name)? as f64
                        } else {
                            self.attribute
                                .as_ref()
                                .ok_or("named Execute requires schema resolver")?(
                                oid, name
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
                if let (Some(scope), Some(database)) = (host.scope_handle(), &self.dbhost) {
                    database.borrow_mut().import_scope(&scope)?;
                }
                let args = values
                    .iter()
                    .map(|v| match v {
                        Value::Null => Ok(super::host::Arg::Null),
                        Value::Database(o) => {
                            let scope = Self::db_scope(o)?;
                            if scope != 0 && self.dbhost.is_none() {
                                return Err("independent DataBase host not configured".into());
                            }
                            Ok(super::host::Arg::Database(scope))
                        }
                        Value::String(s) => Ok(super::host::Arg::String(s)),
                        Value::Number(n) => Ok(super::host::Arg::Number(n.as_f64())),
                        Value::List(list) => {
                            let list=list.borrow();Ok(super::host::Arg::List(super::host::BoundList{
                                scope:list.scope,area:list.area,ids:std::sync::Arc::new(self.list_ids(&list)?),
                            }))
                        }
                        _ => Err(Fault::Host("unsupported SQL argument type".into())),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let bound_list=host.bound_list();
                let query = |scope, sql: &str| {
                    if let Some(host) = &self.dbhost {
                        if let Some(list)=&bound_list {return host.borrow().select_list(sql,list);}
                        if self.cursor_projections { host.borrow().select_cursor(scope, sql) }
                        else { host.borrow().select(scope, sql) }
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
                            fulltext: Default::default(),
                        })
                    }
                };
                let database = self.dbhost.as_ref().map(|h| h.borrow());
                let result = host.call_with_database(&method, &args, &query,
                    database.as_ref().map(|h| &***h)).map_err(|e| {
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
                use super::host::ResultValue as H;
                Ok(match result {
                    H::Null => Value::Null,
                    H::Bool(v) => Value::Bool(v),
                    H::Number(v) => Value::numeric(v),
                    H::Date(millis) => {
                        Value::Date(super::date::Date { millis }.handle())
                    }
                    H::DateArray(items) => {
                        let mut map = HashMap::new();
                        map.insert("length".into(), Value::numeric(items.len() as f64));
                        for (i, millis) in items.into_iter().enumerate() {
                            map.insert(
                                i.to_string(),
                                Value::Date(super::date::Date { millis }.handle()),
                            );
                        }
                        Value::Array(Rc::new(RefCell::new(map)))
                    }
                    H::Decimal(bytes) => Value::Decimal(decimal::Decimal::from_native(&bytes)?),
                    H::DecimalArray(items) => {
                        let mut map = HashMap::new();
                        map.insert("length".into(), Value::numeric(items.len() as f64));
                        for (i, b) in items.iter().enumerate() {
                            map.insert(
                                i.to_string(),
                                Value::Decimal(decimal::Decimal::from_native(b)?),
                            );
                        }
                        Value::Array(Rc::new(RefCell::new(map)))
                    }
                    H::String(v) => Value::String(v.into()),
                    H::Object(oid, scope) => self.document(oid, scope),
                    H::FieldStreams(oid, scope, field, kind) => {
                        let record=std::sync::Arc::new(self.read_document(oid,scope)?);
                        let mut streams=HashMap::new();
                        for (index,data) in record.fields.iter().enumerate() {
                            if data.id==field && data.wire_type==kind {
                                let value=Value::StoredField(std::sync::Arc::new(document_fields::Field {
                                    display:String::new(),oid,scope,record:record.clone(),index,text_items:Default::default(),
                                }));
                                streams.insert(streams.len().to_string(),self.member(value,"Stream".into())?);
                            }
                        }
                        if streams.is_empty() { Value::Null }
                        else {streams.insert("length".into(),Value::numeric(streams.len() as f64));Value::Array(Rc::new(RefCell::new(streams)))}
                    }
                    H::FieldStream(oid, scope, field, kind, ascii) => {
                        let value = self.document_attr(
                            oid,
                            scope,
                            &[
                                Value::numeric(field as f64),
                                Value::Bool(false),
                                Value::numeric(kind as f64),
                            ],
                        )?;
                        if matches!(value, Value::Null) {
                            if ascii { InputStream::value(&[]) } else { Value::Null }
                        } else if kind == 4 && ascii {
                            // JDBC getAsciiStream exposes the text characters,
                            // not the stored KText formatting delimiters.
                            let field = match value {
                                Value::StoredField(field) => field,
                                Value::WritableField(field) => std::sync::Arc::new(field.snapshot()?),
                                _ => return Err("SQL text stream requires a text field".into()),
                            };
                            let plain: Vec<u8> = crate::document::bytes(field.data())?
                                .iter().copied().filter(|b| !matches!(b, 0 | 1)).collect();
                            InputStream::value(&plain)
                        } else {
                            self.member(value, "Stream".into())?
                        }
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
                        InputStream::value(&bytes)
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
            Value::FormTabMethod(tab, _) => {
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
                    m.insert("SetContextString".into(), Value::Native("formList.SetContextString".into()));
                    m.insert("SetWhereObj".into(), Value::Native("formList.SetWhereObj".into()));
                }
                if method == "InsertText" {
                    m.insert(
                        "SetFontAttributes".into(),
                        Value::Native("report.text.set_fonts".into()),
                    );
                    m.insert(
                        "Text".into(),
                        Value::RichStream(Arc::new(super::shared_cell::Cell::new(String::new()))),
                    );
                }
                let object = Rc::new(RefCell::new(m));
                form_doc::RichText::push(&field, object.clone())?;
                Ok(Value::Object(object))
            }
            Value::ListMethod(list, method) => {
                if method == "NumDocByOrder" {
                    let [index] = values.as_slice() else { return Err("List.NumDocByOrder expects an index".into()); };
                    let index = index.number()?;
                    if !index.is_finite() || index < 0.0 || index.fract() != 0.0 {
                        return Err("List.NumDocByOrder invalid index".into());
                    }
                    return Ok(Value::numeric(self.list_item(&list.borrow(), index as usize)?.unwrap_or(0) as f64));
                }
                if method == "CRC" {
                    let [index] = values.as_slice() else {return Err("List.CRC expects an index".into());};
                    let index=index.number()?;
                    if !index.is_finite() || index<0.0 || index.fract()!=0.0
                        || self.list_item(&list.borrow(),index as usize)?.is_none() {
                        return Err("List.CRC index outside list".into());
                    }
                    return Ok(Value::numeric(0.0));
                }
                if method == "IsInArray" {
                    let [value] = values.as_slice() else {
                        return Err("List.IsInArray expects a document id".into());
                    };
                    let id = value.number()?;
                    if !(0.0..=u32::MAX as f64).contains(&id) || id.fract() != 0.0 {
                        return Err("List.IsInArray invalid OID".into());
                    }
                    let list = list.borrow();
                    let id = id as u32;
                    if list.ids.borrow().is_some() {
                        return Ok(Value::Bool(list.ids.contains(id)));
                    }
                    return Ok(Value::Bool(self.list_ids(&list)?.contains(&id)));
                }
                if method == "Delete" {
                    let removed = match values.as_slice() {
                        [Value::List(other)] => self.list_ids(&other.borrow())?,
                        [value] => {
                            let n = value.number()?;
                            if !n.is_finite() || n < 0.0 || n > u32::MAX as f64 || n.fract() != 0.0 {
                                return Err("List.Delete invalid OID".into());
                            }
                            vec![n as u32]
                        }
                        _ => return Err("List.Delete expects a document id or List".into()),
                    };
                    // Removes membership only. Persistent deletion is a
                    // separate Document/Database operation with its own gate.
                    let removed = removed.into_iter()
                        .collect::<std::collections::HashSet<_>>();
                    let target=list.borrow();
                    let mut ids = self.list_ids(&target)?;
                    ids.retain(|id| !removed.contains(id));
                    *target.ids.borrow_mut() = Some(ids);
                    return Ok(Value::Null);
                }
                if method == "Add" {
                    if values.len() != 1 {
                        return Err("List.Add expects a document id".into());
                    }
                    let incoming = if let Value::List(other) = &values[0] {
                        self.list_ids(&other.borrow())?
                    } else {
                        let n = values[0].number()?;
                        if !n.is_finite() || n < 0.0 || n > u32::MAX as f64 || n.fract() != 0.0 {
                            return Err("List.Add invalid OID".into());
                        }
                        vec![n as u32]
                    };
                    let list = list.borrow();
                    if !list.conditions.is_empty() && list.ids.borrow().is_none() {
                        self.list_ids(&list)?;
                    }
                    list.ids.append(&incoming)?;
                    return Ok(Value::Null);
                }
                if method == "Find" {
                    if let [Value::List(other)] = values.as_slice() {
                        let incoming = self.list_ids(&other.borrow())?;
                        let target = list.borrow();
                        let mut ids =
                            if target.ids.borrow().is_none() && target.conditions.is_empty() {
                                incoming.clone()
                            } else {
                                self.list_ids(&target)?
                            };
                        let allowed = incoming
                            .into_iter()
                            .collect::<std::collections::HashSet<_>>();
                        ids.retain(|id| allowed.contains(id));
                        {
                            let mut valid = Vec::with_capacity(ids.len());
                            for id in ids {
                                if self.document_metadata(id, target.scope)?.area == target.area {
                                    valid.push(id);
                                }
                            }
                            ids = valid;
                        }
                        *target.ids.borrow_mut() = Some(ids);
                    } else if values.is_empty() {
                        let mut target=list.borrow_mut();
                        target.query_all = true;
                        self.list_ids(&target)?;
                    } else {
                        return Err("List.Find expects an optional List".into());
                    }
                    return Ok(Value::Null);
                }
                if method == "AddEmptyCondition" {
                    return self.list_empty_condition(&mut list.borrow_mut(), &values);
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
            Value::Native(n) => match n.as_str() {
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
                "__codex_MgmtExport" => self.maintenance_export(&values),
                "__codex_MgmtImport" => self.maintenance_import(&values),
                "__codex_ArchiveLegacyEntry" => Ok(Value::Bool(self.archive_access.legacy_entry)),
                "__codex_ArchiveBeginWrite" => self.archive_begin_write(),
                "__codex_ExchangeBeginWrite" => self.exchange_begin_write(),
                "__codex_ExchangeAutoCourt" => self.exchange_auto_court(&values),
                "__codex_ExchangeAutoFinish" => self.exchange_auto_finish(),
                "__codex_ExchangeInit" => self.exchange_init(&values),
                "__codex_ExchangeCleanup" => self.exchange_cleanup(),
                "__codex_ExchangePack" => self.exchange_pack(&values),
                "__codex_ExchangeUnpack" => self.exchange_unpack(&values),
                "__codex_ExchangeDeliver" => self.exchange_deliver(&values),
                "__codex_ExchangeMailSend" => self.exchange_mail_send(&values),
                "__codex_ExchangeFtpList" => self.exchange_ftp_list(&values),
                "__codex_ExchangeFtpSend" => self.exchange_ftp_send(&values),
                "__codex_ExchangeReceive" => self.exchange_network_receive(),
                "__codex_ExchangeStage" => self.exchange_network_stage(&values),
                "__codex_ExchangeAck" => self.exchange_network_ack(&values),
                "replaceBkmarkCharsInRTF" => self.replace_rtf_bookmarks(&values),
                "attachment.shell" => self.attachment_shell(&values),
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
                "path.SaveState" => self.save_path_settings(receiver, &values, path_settings::Scope::Distribution),
                "path.SaveExchange" => self.save_path_settings(receiver, &values, path_settings::Scope::Exchange),
                "path.SaveInformation" => self.save_path_settings(receiver, &values, path_settings::Scope::Information),
                "settings.SaveState" => self.save_system_path(receiver,&values),
                "settings.At" => self.settings_at(receiver,&values),
                "path.SaveCalendarAccess" => self.save_path_settings(receiver, &values, path_settings::Scope::Calendar),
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
                    if values.len() != 2 {
                        return Err("toLog expects document and text length".into());
                    }
                    let Value::Document(oid, scope, _) = values[0] else {
                        return Err("toLog expects Document".into());
                    };
                    let length = values[1].number()?;
                    if !length.is_finite() || length < 0.0 {
                        return Err("toLog invalid text length".into());
                    }
                    eprintln!("document access: scope={scope} oid={oid} text_bytes={length}");
                    Ok(Value::Null)
                }
                name if name.starts_with("format.") => self.format_call(name, receiver, values.clone()),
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
                        // The Word transfer component encodes spaces as '+'.
                        // A literal plus arrives as %2B and is decoded once.
                        crate::server::percent_decode(&s.replace('+', " "))?.into()
                    } else {
                        let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(&s);
                        if bad {
                            return Err("URL value cannot be encoded as CP1251".into());
                        }
                        let mut out = String::new();
                        for b in bytes.iter() {
                            // KS escape is used for application/x-www-form-urlencoded
                            // values. Native KS escapes '+' (unlike JavaScript escape),
                            // otherwise Base64 classifier SQL becomes a space on input.
                            if b.is_ascii_alphanumeric() || b"@*_-./".contains(b) {
                                out.push(*b as char);
                            } else {
                                out.push_str(&format!("%{b:02X}"));
                            }
                        }
                        out.into()
                    }))
                }
                "stream.StopBuffMode" | "stream.StartBuffMode" => {
                    if !values.is_empty() {
                        return Err("buffer mode takes no arguments".into());
                    }
                    self.http_output.borrow_mut().insert(
                        "\0buffering".into(),
                        Value::Bool(n == "stream.StartBuffMode"),
                    );
                    if n == "stream.StopBuffMode" {
                        self.flush_http_stream()?;
                    }
                    Ok(Value::Null)
                }
                "__codex_LinkFields" => self.selected_schema_links(&values),
                "__codex_DeletePreview" => self.deletion_preview(&values),
                "eval" => {
                    let [source] = values.as_slice() else {
                        return Err("eval expects one expression".into());
                    };
                    let Value::String(source) = source else {
                        return Ok(source.clone());
                    };
                    if source.len() > 2 * 1024 * 1024 || self.eval_depth >= 64 {
                        return Err("eval size/depth limit".into());
                    }
                    let ast = parser::parse_named(&format!("return {source};"), "eval")
                        .map_err(|e| format!("eval expression syntax: {e}"))?;
                    self.eval_depth += 1;
                    let result = self.list(&ast).map_err(|e| match e {
                        Fault::Host(s) if s.contains("is not callable") => {
                            Fault::Script(Value::String(s.into()))
                        }
                        other => other,
                    });
                    self.eval_depth -= 1;
                    match result? {
                        Flow::Return(v) => Ok(v),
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
                    // Native 0076ddb0 accumulates decimal places one at a time.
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
                    if let Value::ReadStream(stream) = &values[0] {
                        let mut stream=stream.borrow_mut();
                        if stream.closed { return Err("Base64 input stream is closed".into()); }
                        let bytes=&stream.data[stream.position..];
                        let output=if n=="ToBase64" {
                            base64::encode_bytes(bytes)?.into_bytes()
                        } else {
                            base64::decode_bytes(std::str::from_utf8(bytes).map_err(|_|"Invalid Base64 stream encoding")?)?
                        };
                        stream.position=stream.data.len();
                        return Ok(InputStream::value(&output));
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
                    // Native 0068ee60 -> 0076d8d0 returns integer zero when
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
                "Object.valueOf" => Err(Fault::api(7010, "Unknown method")),
                "String" | "Number" | "Boolean" => Err(Fault::api(7010, "Unknown method")),
                "scalar.toString" => Ok(Value::String(receiver.as_ref().ok_or("missing scalar receiver")?.text().into())),
                "At" => {
                    if self.replica_startup {
                        return Ok(Value::Bool(true));
                    }
                    if self.http_replica && !self.scheduled_request {
                        return Err("This KS action requires the catalog owner executor".into());
                    }
                    if values.is_empty() || values.len() > 2 {
                        return Err("At requires script[, seconds|HH:MM|deletetask]".into());
                    }
                    let name = values[0].text();
                    let when = match values.get(1) {
                        None => super::scheduler::When::Delay(0),
                        Some(Value::Number(n))
                            if n.is_finite()
                                && *n >= 0.0
                                && *n <= i32::MAX as f64
                                && n.fract() == 0.0 =>
                        {
                            super::scheduler::When::Delay(n.as_f64() as u32)
                        }
                        Some(Value::String(s)) => {
                            let Some(w) = super::scheduler::parse_time(s) else {
                                return Ok(Value::Bool(false));
                            };
                            w
                        }
                        _ => return Err("invalid At time".into()),
                    };
                    let (now, day, minute) = super::scheduler::clock()?;
                    self.scheduler.schedule(
                        format!("{}/{}", self.path.trim_end_matches('/'), name),
                        when,
                        now,
                        day,
                        minute,
                    )?;
                    Ok(Value::Bool(true))
                }
                "pPath" => {
                    if !values.is_empty() {
                        return Err("pPath arguments not implemented".into());
                    }
                    Ok(Value::String(format!(
                        "{}?",
                        self.path.trim_end_matches('/')
                    ).into()))
                }
                "Output" => Ok(self
                    .output_stream
                    .as_ref()
                    .map(|s| Value::ReadStream(s.clone()))
                    .unwrap_or(Value::HttpOutput)),
                "stream.Print" | "stream.PrintS" | "stream.write" => {
                    for v in &values {
                        if n == "stream.Print" {
                            self.write_filtered(&v.text())?;
                        } else {
                            self.write(&v.text())?;
                        }
                    }
                    Ok(Value::Null)
                }
                _ => Err(format!("unknown native {n}").into()),
            },
            Value::ReadOnlyObject(o)
                if label == "Struct"
                    && values.is_empty()
                    && matches!(receiver, Some(Value::Database(_))) =>
            {
                Ok(Value::ReadOnlyObject(o))
            }
            Value::Function(f) => self.invoke_values(f, &values, receiver, label.clone()),
            // These JavaScript functions are absent from native KS. Their
            // names read as undefined, but a call is a catchable KS error.
            // A lexical binding or a with receiver still takes precedence.
            Value::Null if receiver.is_none() && matches!(label.as_str(), "isNaN" | "isFinite") => {
                Err(Fault::api(7010, "Unknown method"))
            }
            Value::Null if matches!(&receiver, Some(Value::Object(o)|Value::Array(o)|Value::ReadOnlyObject(o)|Value::Application(o)) if o.borrow().contains_key(&label)) => Err(Fault::api(7010,"")),
            Value::Null if receiver.is_none()
                && self.scopes.iter().any(|scope| scope.borrow().contains_key(&label)) => {
                // Calling an explicitly bound undefined value is a script
                // error. An absent host binding remains a fatal host error.
                Err(Fault::api(7010, format!("'{label}' is not callable")))
            }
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
            _ => Err(format!(
                "KS member or function '{label}' is not callable; host binding may be required"
            )
            .into()),
        }
        })();
        if let Err(error) = &result { self.diagnostic_native(&label, &values, error); }
        result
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
        // Retain the exact native job for fatal-fault reporting, without
        // changing another executor's explicitly joined job or its signals.
        if self.scheduled_request && _label == "_executeJob" {
            if let Some(Value::Object(job)) = &receiver {
                self.scheduled_job = Some(job.clone());
            }
        }
        // Keep the caller's arguments available for error diagnostics without
        // cloning the vector on every call. Only registry argument rewriting
        // needs an owned vector before binding the function parameters.
        let mut values = std::borrow::Cow::Borrowed(values);
        shared_graph::refresh(&f.properties)?;
        if _label == "waitForJobEnd"
            && matches!(f.properties.borrow().get("\0name"), Some(Value::String(name)) if **name == *"mp_at_CJobsQueue_waitForJobEnd")
        {
            if let Some(value) = self.run_waited_calendar_job(&values, receiver.as_ref())? {
                return Ok(value);
            }
        }
        if _label == "formRegistry" || f.name.as_deref() == Some("CRegGenerator_formRegistry") {
            let owner = receiver.clone().unwrap_or(self.get("this")?);
            if self.registry_is_filter_only(&owner)? {
                return Ok(Value::Null);
            }
        }
        let registry_cell = if _label == "fullCell" {
            self.registry_cell_target(values.to_mut())?
        } else {
            None
        };
        if _label == "CRegGenerator_getArrayCells" && self.get("bword")?.text() != "1" {
            let owner = receiver.clone().unwrap_or(self.get("this")?);
            self.assign_member(owner, "isDirectHTML".into(), Value::Bool(true))?;
        }
        if _label == "jc_expandXPathExcelCells"
            || f.name.as_deref() == Some("jc_expandXPathExcelCells")
        {
            let result = self.report_excel(&values);
            if let Err(error) = &result { self.diagnostic_native(&_label, &values, error); }
            return result;
        }
        if _label == "mp_xml_createDocument" || f.name.as_deref() == Some("mp_xml_createDocument") {
            let result = self.report_xml_document(&values);
            if let Err(error) = &result { self.diagnostic_native(&_label, &values, error); }
            return result;
        }
        if f.name.as_deref() == Some("CXporter__writeXml")
            || matches!(f.properties.borrow().get("\0name"), Some(Value::String(n)) if **n == *"CXporter__writeXml") {
            return self.bras_write_xml(&values);
        }
        let mut scope = HashMap::new();
        if f.local_assignments { scope.insert("\0local_assignments".into(), Value::Bool(true)); }
        scope.insert("this".into(), receiver.unwrap_or(self.get("this")?));
        let args = CallArguments::new(values.to_vec());
        self.call_arguments.push((f.clone(), args.clone()));
        // Dynamic with bindings belong to the calling statement, not the callee.
        let outer_with = std::mem::take(&mut self.with_objects);
        let name = f.name.clone().or_else(|| f.properties.borrow().get("\0name").map(Value::text));
        if let Some(name) = name {
            let mut invocation = (*f).clone();
            invocation.activation_args = Some(args);
            scope.insert(name, Value::Function(Rc::new(invocation)));
        }
        // Parameters shadow the invocation name. There is no implicit bare
        // `arguments` variable in native KS; globals/parameters keep that name.
        for (i, p) in f.params.iter().enumerate() {
            scope.insert(p.clone(), values.get(i).cloned().unwrap_or(Value::Null));
        }
        let outer_scopes = std::mem::replace(&mut self.scopes, f.env.as_ref().clone());
        self.scopes.push(Rc::new(RefCell::new(scope)));
        self.diagnostic_enter(&_label, &f);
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
        self.diagnostics.frames.pop();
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
        self.call_arguments.pop();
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
                if std::env::var_os("KODEKS_TRACE").is_some_and(|s| s == "1") {
                    eprintln!("KS exception through {_label}: {}", v.text());
                }
                Fault::Script(v)
            }
            other => other,
        })?;
        match r {
            Flow::Return(v) => {
                if let Some(field) = registry_cell {
                    let html = self.rich_html(&field)?;
                    if !html.is_empty() {
                        return Ok(Value::String((html + &v.text()).into()));
                    }
                }
                Ok(v)
            }
            Flow::Next => {
                if let Some(field) = registry_cell {
                    let html = self.rich_html(&field)?;
                    if !html.is_empty() {
                        return Ok(Value::String(html.into()));
                    }
                }
                Ok(Value::Null)
            }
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
        let (code, headers) = self.response_headers()?;
        let compatible = code == 200 && !headers.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case("Content-Type")
                && !value.eq_ignore_ascii_case("text/html; charset=windows-1251")
        });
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
        self.clear_error_diagnostic();
        self.steps = 0;
        self.output.clear();
        self.binary_output = None;
        let result = self.list(stmts);
        if matches!(result, Err(Fault::Return(..))) && self.output.is_empty()
            && self.binary_output.is_none()
            && !self.http_stream.as_ref().is_some_and(|stream| stream.started()) {
            // Native URL forms terminated by a nonlocal return have no content.
            // Preserve an explicitly selected response code and sent headers.
            self.http_output.borrow_mut().entry("Code".into()).or_insert(Value::integer(204));
        }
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
        self.render(stmts)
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
    if let (Some(a), Some(b)) = (a.document_identity(), b.document_identity()) { return a == b; }
    for (doc, other) in [(a, b), (b, a)] {
        if let Some((_, oid)) = doc.document_identity() {
            match other { Value::Number(n) => return oid as f64 == *n,
                Value::String(s) => return s.parse::<u32>().ok() == Some(oid), _ => {} }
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
            *boolean.text() == **s
        }
        (Value::Number(a), Value::Number(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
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
        (Value::Number(n), Value::String(s)) | (Value::String(s), Value::Number(n)) => *n.to_string() == **s,
        (Value::Document(oid, _, _), Value::Number(n))
        | (Value::Number(n), Value::Document(oid, _, _)) => *oid as f64 == *n,
        (Value::Document(oid, _, _), Value::String(s))
        | (Value::String(s), Value::Document(oid, _, _)) => {
            s.trim().parse::<f64>().ok() == Some(*oid as f64)
        }
        _ => equal(a, b),
    }
}
fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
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
        (Value::String(a), Value::String(b)) => Rc::ptr_eq(a, b),
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Object(a), Value::Object(b))
        | (Value::Array(a), Value::Array(b))
        | (Value::Arguments(a), Value::Arguments(b))
        | (Value::ReadOnlyObject(a), Value::ReadOnlyObject(b)) => Rc::ptr_eq(a, b),
        (Value::Xml(a), Value::Xml(b)) => Arc::ptr_eq(a, b),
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
