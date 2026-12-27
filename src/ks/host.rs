//! KS SQL handles, independent result cursors and native getter conversions.
use std::sync::Arc;
use super::shared_cell::SnapshotCell;
use super::date::SqlDate;
use super::runtime::StatementList;
#[derive(Clone, Debug)]
pub enum Handle {
    Manager,
    Connection(Arc<SnapshotCell<Connection>>),
    Statement(Arc<SnapshotCell<Statement>>),
    Rows(Arc<SnapshotCell<Rows>>),
}


impl Handle {
    fn connection(&self) -> Option<Arc<SnapshotCell<Connection>>> {
        match self {
            Self::Manager => None,
            Self::Connection(c) => Some(c.clone()),
            Self::Statement(s) => Some(s.inspect(|s| s.connection.clone())),
            Self::Rows(r) => Some(r.inspect(|r| r.connection.clone())),
        }
    }
    pub(crate) fn scope_handle(&self) -> Option<super::database::ScopeHandle> {
        self.connection().and_then(|c| c.inspect(|c| c.shared_scope.clone()))
    }
    pub(crate) fn bind_scope(&self, host: &dyn super::database::DatabaseHost) {
        if let Some(c) = self.connection() {
            let (scope, unbound) = c.inspect(|c| (c.scope, c.shared_scope.is_none()));
            if scope != 0 && unbound {
                let shared_scope = host.export_scope(scope);
                let mut connection = c.borrow_mut();
                if connection.shared_scope.is_none() { connection.shared_scope = shared_scope; }
            }
        }
    }
    pub(crate) fn transferable(&self) -> bool {
        self.database_scope().is_none_or(|s| s == 0) || self.scope_handle().is_some()
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Manager, Self::Manager) => true,
            (Self::Connection(a), Self::Connection(b)) => Arc::ptr_eq(a, b),
            (Self::Statement(a), Self::Statement(b)) => Arc::ptr_eq(a, b),
            (Self::Rows(a), Self::Rows(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
    pub(super) fn is_prepared(&self) -> bool {
        matches!(self, Self::Statement(s) if s.inspect(|s| s.prepared))
    }
    pub(super) fn type_name(&self) -> &'static str {
        match self {
            Self::Manager => "DriverManager",
            Self::Connection(_) => "JDBCConnection",
            // This spelling is part of the K5 typeof contract.
            Self::Statement(_) if self.is_prepared() => "JDBCPreparedStatment",
            Self::Statement(_) => "JDBCStatement",
            Self::Rows(_) => "JDBCResult",
        }
    }
    // Copy the statement's current result pointer before taking the cursor
    // lock. The two handles have independent locks.
    pub(super) fn result_owner(&self) -> Option<Arc<()>> {
        let rows = match self {
            Self::Rows(r) => r.clone(),
            Self::Statement(s) => s.inspect(|s| s.result.clone())?,
            _ => return None,
        };
        Some(rows.inspect(|r| r.execution.clone()))
    }
    pub(crate) fn bound_list(&self) -> Option<StatementList> {
        match self {Self::Statement(s)=>s.inspect(|s| s.bound_list.clone()),_=>None}
    }
    pub(crate) fn list_snapshot(&self) -> Result<(u32,u16,Vec<u32>),String> {
        let Self::Rows(r)=self else{return Err("Expected SQL result list".into());};
        let r = r.borrow();
        let (closed, connection, area) = (r.closed, r.connection.clone(), r.area);
        let (connection_closed, scope) = connection.inspect(|c| (c.closed, c.scope));
        if closed || connection_closed { return Err("SQL result closed".into()); }
        r.join.check_comparison()?;
        Ok((scope, area.unwrap_or(0), r.all_ids()?))
    }
    pub(crate) fn database_scope(&self) -> Option<u32> {
        self.connection().map(|c| c.inspect(|c| c.scope))
    }
}
#[derive(Clone, Debug)]
pub struct Connection {
    closed: bool,
    scope: u32,
    shared_scope: Option<super::database::ScopeHandle>,
}
#[derive(Clone, Debug)]
pub struct Statement {
    connection: Arc<SnapshotCell<Connection>>,
    sql: String,
    prepared: bool,
    closed: bool,
    result: Option<Arc<SnapshotCell<Rows>>>,
    bound_list: Option<StatementList>,
    execution_error: Option<String>,
}
#[derive(Clone,Debug)]
pub struct BoundList {
    pub scope: u32,
    pub area: u16,
    // None is the entire area, Some(empty) is an explicitly empty list.
    pub ids: Option<Arc<Vec<u32>>>,
}
impl BoundList {
    pub(crate) fn mixed_area() -> crate::db::schema::Area {
        crate::db::schema::Area {
            id: u16::MAX, name: "KODEKS_DOCLIST".into(), flags: 0, fields: Default::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Rows {
    join: JoinState,
    execution: Arc<()>,
    pub area: Option<u16>,
    connection: Arc<SnapshotCell<Connection>>,
    oids: Arc<Vec<u32>>,
    projection: Projection,
    expressions: bool,
    cells: Arc<Vec<Vec<ColumnValues>>>,
    // The current record is retained only when it can escape the cursor
    // (OBJECT/Stream). Scalar projections can use a partial DB4 decoder.
    row_cache: Option<Vec<ColumnValues>>,
    record: Option<Arc<crate::db::fields::Record>>,
    revision: Option<u16>,
    // Changing position recreates the row's OBJECT, even for absolute(current).
    generation: u64,
    needs_record: bool,
    cursor_fields: Option<Vec<Option<(u16, u16)>>>,
    // Only a union of different areas needs a per-position area id.
    cursor_areas: Option<Arc<[u16]>>,
    cursor_window: Option<(usize, usize)>,
    pub fulltext: Arc<crate::db::free_text::ResultData>,
    position: i64,
    // ORDER BY materializes an indexed cursor. Its reverse step is
    // unavailable until the first seek, even after beforeFirst().
    ordered_unpositioned: bool,
    // A failed prefix search sets BOTH cursor boundary flags until a move.
    prefix_miss: bool,
    lazy: Option<super::database::ObjectCursor>,
    closed: bool,
    mount_revision: Option<u64>,
}
impl Connection {
    fn mount_revision(&self) -> Option<u64> {
        self.shared_scope.as_ref().and_then(|s| s.lock().ok().map(|s| s.revision))
    }
}
impl Rows {
    fn current_area(&self) -> Option<u16> {
        match &self.cursor_areas {
            Some(areas) => areas.get(self.position as usize).copied(),
            None => self.area,
        }
    }

    // An object-only cursor has no field conversions or expressions to evaluate
    // on next(). Never force a lazy scan to see whether a shortcut would pay.
    pub(super) fn materialized_tail(&self) -> Option<i64> {
        if self.position != 1 || self.lazy.is_some() || self.prefix_miss || self.closed
            || self.oids.len() < 10_000 || self.expressions || !self.cells.is_empty()
            || !matches!(self.projection.0.as_slice(), [Column::Object] | [Column::Object,Column::Annotation]) { return None; }
        let connection = self.connection.borrow();
        if connection.closed || connection.mount_revision() != self.mount_revision { return None; }
        Some(i64::try_from(self.oids.len()).ok()? - 2)
    }
    pub(super) fn consume_tail(&mut self, expected: i64) -> Option<()> {
        if self.materialized_tail()? != expected { return None; }
        self.seek(expected + 2);
        Some(())
    }
    /// Prefix lookup follows the object-name index, independently of the
    /// projection and output order. Return the selected object's position
    /// in this result set. Read only metadata, never full document streams.
    fn prefix_position(
        &self,
        database: &dyn super::database::DatabaseHost,
        scope: u32,
        prefix: &str,
    ) -> Result<Option<i64>, String> {
        let (encoded, _, bad) = encoding_rs::WINDOWS_1251.encode(prefix);
        if bad { return Ok(None); }
        let prefix = crate::db::text_sort_key(&encoded);
        let mut best: Option<(Vec<u8>, u32, i64)> = None;
        let mut at = 0i64;
        while let Some(id) = self.oid_at(at)? {
            if at % 1024 == 0 { crate::execution::check()?; }
            if let Some(name) = database.metadata(scope, id)?.and_then(|m| m.name) {
                let key = crate::db::text_sort_key(&name);
                if key.starts_with(&prefix)
                    && best.as_ref().is_none_or(|(prev, oid, _)| (&key, id) < (prev, *oid))
                {
                    best = Some((key, id, at));
                }
            }
            at += 1;
        }
        Ok(best.map(|(_, _, position)| position))
    }

    pub(super) fn before_first(&self) -> bool { self.position < 0 || self.prefix_miss }
    pub(super) fn after_last(&self) -> Result<bool, String> {
        Ok(self.position >= 0 && self.oid_at(self.position)?.is_none())
    }

    fn contains_oid(&self, id: u32) -> Result<bool, String> {
        let Some(cursor) = &self.lazy else { return Ok(self.oids.contains(&id)); };
        // A lazy result can be millions of records long. Search the shared
        // sequence to the first match without cloning it or seeking the cursor.
        let mut rows = cursor.rows.lock().map_err(|_| "SQL cursor lock poisoned")?;
        let mut index = 0;
        while let Some(oid) = rows.row(index)? {
            if index % 1024 == 0 { crate::execution::check()?; }
            if oid == id { return Ok(true); }
            index += 1;
        }
        Ok(false)
    }
    fn oid_at(&self, position: i64) -> Result<Option<u32>, String> {
        if position < 0 { return Ok(None); }
        if let Some(cursor) = &self.lazy {
            cursor.rows.lock().map_err(|_| "SQL cursor lock poisoned")?.row(position as usize)
        } else { Ok(self.oids.get(position as usize).copied()) }
    }
    fn all_ids(&self) -> Result<Vec<u32>, String> {
        if let Some(cursor) = &self.lazy {
            cursor.rows.lock().map_err(|_| "SQL cursor lock poisoned")?.all()
        } else { Ok(self.oids.as_ref().clone()) }
    }
    fn len(&self) -> Result<usize, String> {
        if let Some(cursor) = &self.lazy {
            cursor.rows.lock().map_err(|_| "SQL cursor lock poisoned")?.len()
        } else { Ok(self.oids.len()) }
    }
    pub(super) fn generation(&self) -> u64 { self.generation }
    fn seek(&mut self, position: i64) {
        if position >= 0 { self.ordered_unpositioned = false; }
        self.position = position;
        self.prefix_miss = false;
        self.row_cache = None;
        self.record = None;
        self.revision = None;
        self.generation = self.generation.wrapping_add(1);
    }
    // OID and FREETEXT_RANK are integer pseudo-columns. A joined OID can
    // refer to a different record than the current row of the outer cursor.
    fn integer_column(&self, col: usize, oid: u32) -> Option<u32> {
        match &self.projection.0[col] {
            Column::Oid => Some(match self.cell(col) {
                Some(ColumnValues::IdentityOid(id)) => *id,
                _ => oid,
            }),
            Column::FreeTextRank => Some(self.fulltext.ranks.get(&oid).copied().unwrap_or(0)),
            _ => None,
        }
    }
    fn cell(&self, col: usize) -> Option<&ColumnValues> {
        self.cells
            .get(self.position as usize)
            .and_then(|row| row.get(col))
            .or_else(|| {
                self.row_cache.as_ref().and_then(|row| row.get(col))
            })
    }
}
pub enum Arg<'a> {
    Invalid,
    List(StatementList),
    Null,
    Database(u32),
    String(&'a str),
    // The KS integer tag is checked by the caller. SQL consumes the low
    // DWORD for ordinals, OIDs and absolute positions, also on a 64-bit VM.
    Integer(i32),
}
pub enum ResultValue {
    Null,
    Bool(bool),
    BoxedBool(bool),
    UndefinedElement,
    Number(f64),
    Object(u32, u32, Option<Arc<crate::db::fields::Record>>, Option<u16>, u64),
    Annotation(u32, u32),
    EmptyStream,
    FieldStream {
        oid: u32, scope: u32, field: u16, kind: u16, all: bool,
        image: Option<Arc<crate::db::fields::Record>>,
    },
    String(String),
    IntArray(Vec<i32>),
    StringArray(Vec<String>),
    Date(SqlDate),
    DateArray(Vec<SqlDate>),
    Decimal([u8; 34]),
    // The projection still carries the original SQL exponent and sign.
    NumericExpression(super::runtime::decimal::SqlNumber, bool),
    DecimalArray(Vec<[u8; 34]>),
    Handle(Handle),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Column {
    All,
    Object,
    FreeTextRank,
    Annotation,
    Oid,
    // Bind to attribute 1, but keep the projected name for getString(name).
    Name,
    Field(String),
    Expression(Arc<super::sql::Expression>),
}
impl Column {
    pub(super) fn name(&self) -> &str {
        match self {
            Self::All => "*",
            Self::Object => "OBJECT",
            Self::FreeTextRank => "FREETEXT_RANK",
            Self::Annotation => "ANNOTATION(OBJECT)",
            Self::Oid => "OID",
            Self::Name => "KODEKS_NAME",
            Self::Field(name) => name,
            Self::Expression(_) => "",
        }
    }
    pub(super) fn is_field(&self) -> bool {
        matches!(self, Self::Name | Self::Field(_))
    }
    pub(crate) fn definition<'a>(&self, area: &'a crate::db::schema::Area) -> Option<&'a crate::db::schema::Field> {
        match self {
            Self::Name => area.fields.get(&1),
            Self::Field(name) => area.fields.values().find(|f| f.name == *name),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Projection(pub Vec<Column>, Vec<Option<String>>);
impl Projection {
    pub fn new(columns: Vec<Column>) -> Self {
        Self(columns, Vec::new())
    }
    // Ordinary cursors bind the physical field and expose its label.
    // A nested SELECT can also use the label during name resolution.
    pub(super) fn label(&self, index: usize) -> Option<String> {
        self.1.get(index).cloned().flatten()
    }
    pub(super) fn set_label(&mut self, index: usize, label: String) {
        self.1.resize_with(index + 1, || None);
        self.1[index] = Some(label);
    }
    pub fn has_fields(&self) -> bool {
        self.0.iter().any(|c| c.is_field() || matches!(c, Column::All))
    }
    pub fn resolve(&self, area: &crate::db::schema::Area) -> std::borrow::Cow<'_, Self> {
        if self.0 == [Column::All] {
            // Native SELECT * follows DefFields attribute order, then OID.
            // OBJECT is not implicit. Text/binary fields remain stream columns.
            std::borrow::Cow::Owned(Self::new(area.fields.values().map(|f| Column::Field(f.name.clone()))
                .chain(std::iter::once(Column::Oid)).collect()))
        } else { std::borrow::Cow::Borrowed(self) }
    }
    fn index(&self, args: &[Arg<'_>]) -> Result<Option<usize>, String> {
        match args {
            [Arg::String(""), ..] => Ok((!self.0.is_empty()).then_some(0)),
            [Arg::String(name), ..] => self
                .0
                .iter()
                .enumerate()
                .position(|(i, c)| self.1.get(i).and_then(Option::as_deref)
                    .unwrap_or_else(|| c.name()) == *name)
                .map(Some)
                .ok_or_else(|| api_error(668, &format!("Ошибка выполнения SQL 42S22 \nНесуществующее поле: {name}"))),
            [Arg::Integer(n), ..] => Ok((*n as usize).checked_sub(1)
                .filter(|&index| index < self.0.len())),
            _ => Err(api_error(7002, "")),
        }
    }
}
/// A join can open a cursor before the first pair has been compared.
/// A source with no rows, by contrast, prevents opening that cursor.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinState {
    #[default]
    Regular,
    NoMatches,
    IncompatibleFields,
    MixedUnion,
    UnionMultiOrder,
}

impl JoinState {
    // A union statement can execute before its result sorter is opened.
    // The caller must be able to catch this error at getResultSet().
    fn open(self) -> Result<(), String> {
        let detail = match self {
            Self::MixedUnion => "UNION & INNER JOIN",
            Self::UnionMultiOrder => "UNION & twin ORDER BY",
            _ => return Ok(()),
        };
        Err(api_error(668, &format!("Ошибка выполнения SQL HY000 \nОперация не поддерживается: {detail}")))
    }

    fn check_comparison(self) -> Result<(), String> {
        if self == Self::IncompatibleFields {
            return Err(api_error(668, "Ошибка выполнения SQL HY004 \nОшибочный тип операндов: ="));
        }
        Ok(())
    }
}

/// A cursor can project columns from different aliases of a UNION JOIN.
/// Resolve the columns once, keep their physical type, and read each record
/// only at the position where its value is requested.
#[derive(Debug)]
pub(crate) struct UnionLayout {
    pub fields: Vec<Option<(u16, u16)>>,
    pub areas: Vec<u16>,
}

#[derive(Debug, Default)]
pub struct QueryData {
    pub(crate) union: Option<UnionLayout>,
    pub(crate) join: JoinState,
    pub area: Option<u16>,
    pub oids: Vec<u32>,
    pub cells: Vec<Vec<ColumnValues>>,
    pub fulltext: crate::db::free_text::ResultData,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnValues {
    Identity,
    IdentityOid(u32),
    Strings(Vec<String>),
    Links(Vec<u32>),
    Dates(Vec<SqlDate>),
    Timestamps(Vec<SqlDate>),
    Decimals(Vec<[u8; 34]>),
    StreamRef { oid: u32, field: u16, kind: u16, present: bool },
}
impl ColumnValues {
    fn is_empty(&self) -> bool {
        match self {
            Self::Strings(v) => v.is_empty(),
            Self::Links(v) => v.is_empty(),
            Self::Dates(v) | Self::Timestamps(v) => v.is_empty(),
            Self::Decimals(v) => v.is_empty(),
            Self::StreamRef { present, .. } => !present,
            Self::Identity | Self::IdentityOid(_) => false,
        }
    }
}
pub type ScriptQuery = super::sql::Select;

// Preserve catchable, verified native API errors without treating unknown
// implementation paths or database read failures as script exceptions.
pub(crate) fn api_error(code: u32, text: &str) -> String {
    format!("\0JDBC:{code}:{text}")
}
pub(super) fn error_parts(error: &str) -> Option<(u32, &str)> {
    let (code, text) = error.strip_prefix("\0JDBC:")?.split_once(':')?;
    Some((code.parse().ok()?, text))
}

pub(super) fn row_getter(name: &str) -> bool {
    matches!(name,
        "getString" | "_getString" | "getDate" | "_getDate" |
        "getLongDouble" | "_getLongDouble" | "getInt" | "_getInt" |
        "getObject" | "_getObject" | "getAsciiStream" | "getStream" | "_getStream")
}
pub(super) fn row_method(name: &str) -> bool {
    row_getter(name) || matches!(name,
        "close" | "findColumn" | "clearWarnings" | "next" | "prev" |
        "afterLast" | "beforeFirst" | "isAfterLast" | "isBeforeFirst" |
        "absolute" | "isEmpty" | "getSize" | "_getEstimatedSize" | "_searchByPrefix" | "_isExistOID")
}

// A registered but unavailable JDBC operation raises 7010 with an empty
// errText. Unknown member names use normal KS call dispatch instead.
impl Handle {
    pub(super) fn has_method(&self, name: &str) -> bool {
        match self {
            Self::Manager => name == "getConnection",
            Self::Rows(_) => row_method(name),
            Self::Connection(_) => matches!(name,
                "createStatement" | "prepareStatement" | "_cancelSearch" |
                "clearWarnings" | "close" | "commit" | "getAutoCommit" | "getCatalog" |
                "getMetaData" | "getTransactionIsolation" | "getWarnigs" | "isClosed" |
                "isReadOnly" | "nativeSQL" | "prepareCall" | "rollback" | "setAutoCommit" |
                "setCatalog" | "setReadOnly" | "setTransactionIsolation"),
            Self::Statement(_) => matches!(name,
                "cancel" | "clearWarnings" | "close" | "execute" | "executeQuery" |
                "executeUpdate" | "getMaxFieldSize" | "getMaxRows" | "getMoreResults" |
                "getQueryTimeout" | "getResultSet" | "getUpdateCount" | "getWarnings" |
                "getCursorName" | "setEscapeProcessing" | "setMaxFieldSize" | "setMaxRows" |
                "setQueryTimeout" | "_ShowQueryPlan")
                || (matches!(name, "clearParameters" | "setBoolean" | "setDate" |
                    "setString" | "setBigDecimal") && self.is_prepared()),
        }
    }

    fn method_error(&self, name: &str) -> String {
        api_error(7010, if self.has_method(name) { "" } else { "Object doesn't have '' method" })
    }
}

pub fn script_query(sql: &str) -> Result<ScriptQuery, String> {
    let result = super::sql::parse(sql).or_else(|error| {
        super::sql_join::parse(sql, None)?
            .map(|join| join.signature())
            .ok_or(error)
    });
    if let Err(error) = &result {
        if std::env::var_os("KODEKS_TRACE").is_some_and(|v| v == "1") {
            eprintln!("KS SQL parse failed: {error}; query={sql}");
        }
    }
    result
}
impl Handle {
    fn prepare_row(
        r: &mut Rows,
        method: &str,
        host: &dyn super::database::DatabaseHost,
        connection: &Connection,
    ) -> Result<(), String> {
        if !row_getter(method) { return Ok(()); }
        if r.closed
            || connection.closed
            || !r.cells.is_empty()
            || !r.projection.has_fields()
            || r.position < 0
            || r.position as usize >= r.oids.len()
        {
            return Ok(());
        }
        let position = r.position as usize;
        if r.row_cache.is_some() {
            return Ok(());
        }
        let scope = connection.scope;
        if r.oids.len() >= 64 && !r
            .cursor_window
            .is_some_and(|(start, end)| (start..end).contains(&position))
        {
            let start = position / 1024 * 1024;
            let end = (start + 1024).min(r.oids.len());
            host.prepare_cursor(scope, &r.oids[start..end])?;
            r.cursor_window = Some((start, end));
        }
        let area_id = r.current_area().ok_or("SQL cursor area missing")?;
        if r.cursor_fields.is_none() {
            let schema = host.shared_schema(scope)?;
            let area = schema.areas.get(&area_id).ok_or("SQL cursor area absent")?;
            let fields = r
                .projection
                .0
                .iter()
                .map(|c| match c {
                    c if c.is_field() => c.definition(area)
                        .map(|f| Some((f.id, f.kind)))
                        .ok_or_else(|| format!("Unknown SQL field {}", c.name())),
                    _ => Ok(None),
                })
                .collect::<Result<Vec<_>, String>>()?;
            r.needs_record |= fields.iter().flatten().any(|(_, k)| matches!(k, 4 | 8 | 14));
            r.cursor_fields = Some(fields);
        }
        let oid = r.oids[position];
        let fields = r.cursor_fields.as_ref().unwrap();
        let row = if r.needs_record {
            crate::execution::check()?;
            let (record, version) = host.read_versioned(scope, oid)?.ok_or_else(|| api_error(603, ""))?;
            let row = host.project_record(oid, area_id, fields, &record)?;
            r.record = Some(Arc::new(record));
            r.revision = version;
            row
        } else {
            host.project_row(scope, oid, area_id, fields)?
        };
        r.row_cache = Some(row);
        Ok(())
    }
    pub(crate) fn call_with_database(
        &self,
        method: &str,
        args: &[Arg<'_>],
        query: &dyn Fn(u32, &str) -> Result<QueryData, String>,
        database: Option<&dyn super::database::DatabaseHost>,
        edited: Option<(u64, Arc<crate::db::fields::Record>)>,
    ) -> Result<ResultValue, String> {
        use ResultValue as V;
        match self {
            Self::Manager if method == "getConnection" => {
                let scope = match args.first() {
                    Some(Arg::Database(id)) => *id,
                    None | Some(Arg::Null | Arg::String("")) => 0,
                    _ => return Ok(V::Null),
                };
                Ok(V::Handle(Self::Connection(Arc::new(SnapshotCell::new(
                    Connection { closed: false, shared_scope: None, scope },
                )))))
            }
            Self::Connection(c) => {
                let scope = c.borrow().scope;
                if c.borrow().closed { return Err("SQL connection closed".into()); }
                let mut statement = Statement {
                    connection: c.clone(), prepared: method == "prepareStatement",
                    sql: String::new(), closed: false, result: None,
                    bound_list: None, execution_error: None,
                };
                match method {
                    "createStatement" => {}
                    "prepareStatement" => {
                        let Some(Arg::String(sql)) = args.first() else {
                            return Err(api_error(7002, ""));
                        };
                        statement.bound_list = match args.get(1) {
                            None | Some(Arg::Null) => None,
                            Some(Arg::List(list)) if list.scope == scope => Some(list.clone()),
                            _ => return Err(api_error(7002, "")),
                        };
                        statement.execution_error = super::sql_errors::prepare(
                            sql, database, scope, statement.bound_list.as_ref().map(|l| l.area),
                        )?;
                        statement.sql = (*sql).to_owned();
                    }
                    _ => return Err(self.method_error(method)),
                }
                Ok(V::Handle(Self::Statement(Arc::new(SnapshotCell::new(statement)))))
            }
            Self::Statement(s) => {
                let mut s = s.borrow_mut();
                if s.closed || s.connection.borrow().closed {
                    return Err("SQL statement/connection closed".into());
                }
                match method {
                    "execute" => {
                        // A failed execute also detaches the previous result.
                        // Existing independently obtained cursors stay usable.
                        s.result = None;
                        let scope = s.connection.borrow().scope;
                        let sql = if s.prepared {
                            if let Some(error) = &s.execution_error { return Err(error.clone()); }
                            match args.first() {
                                None | Some(Arg::Null) => (),
                                _ => return Err(api_error(7002, "")),
                            }
                            s.sql.as_str()
                        } else {
                            let sql = match args.first() {
                                None | Some(Arg::Null) => "",
                                Some(Arg::String(sql)) => *sql,
                                _ => return Err(api_error(7002, "")),
                            };
                            if let Some(error) = super::sql_errors::prepare(sql, database, scope, None)? {
                                return Err(error);
                            }
                            match args.get(1) {
                                None | Some(Arg::Null) => (),
                                _ => return Err(api_error(7002, "")),
                            }
                            sql
                        };
                        let lazy = if s.bound_list.is_none() {
                            database.map(|host| host.object_cursor(scope, sql)).transpose()?.flatten()
                        } else { None };
                        let QueryData {
                            union,
                            join,
                            area,
                            oids,
                            cells,
                            fulltext,
                        } = if let Some(cursor) = &lazy {
                            QueryData { area: Some(cursor.area), ..Default::default() }
                        } else { query(scope, sql).map_err(|e| super::sql_errors::execution_error(e, sql))? };
                        let parsed = script_query(sql)?;
                        let mut projection = parsed.projection;
                        if projection.0 == [Column::All] {
                            let host = database.ok_or("SELECT * requires a database schema")?;
                            let schema = host.shared_schema(s.connection.borrow().scope)?;
                            let area = schema.areas.get(&area.ok_or("SQL result area missing")?)
                                .ok_or("SQL result area absent from schema")?;
                            projection = projection.resolve(area).into_owned();
                        }
                        // Identity-only cursors do not materialize cell arrays.
                        if !cells.is_empty() && oids.len() > super::sql::MAX_SQL_ROWS {
                            return Err("SQL row limit".into());
                        }
                        let mut needs_record = projection.0.contains(&Column::Object);
                        let (cursor_fields, cursor_areas) = match union {
                            Some(layout) => {
                                if layout.areas.len() != oids.len() || layout.fields.len() != projection.0.len() {
                                    return Err("SQL union cursor layout mismatch".into());
                                }
                                needs_record |= layout.fields.iter().flatten()
                                    .any(|(_, k)| matches!(k, 4 | 8 | 14));
                                (Some(layout.fields), Some(Arc::from(layout.areas)))
                            }
                            None => (None, None),
                        };
                        let r = Arc::new(SnapshotCell::new(Rows {
                            join,
                            execution: Arc::new(()),
                            mount_revision: s.connection.borrow().mount_revision(),
                            area,
                            connection: s.connection.clone(),
                            oids: Arc::new(oids),
                            cells: Arc::new(cells),
                            row_cache: None,
                            record: None,
                            revision: None,
                            generation: 0,
                            needs_record,
                            cursor_fields,
                            cursor_areas,
                            cursor_window: None,
                            fulltext: Arc::new(fulltext),
                            expressions: projection.0.iter().any(|c| matches!(c, Column::Expression(_))),
                            projection,
                            position: -1,
                            ordered_unpositioned: !parsed.order.is_empty(),
                            prefix_miss: false,
                            lazy,
                            closed: false,
                        }));
                        // Membership is already known. Do not sort/read a row
                        // merely to answer execute() or _getEstimatedSize().
                        let nonempty = {
                            let rows = r.borrow();
                            rows.join != JoinState::Regular || rows.lazy.as_ref().map_or(!rows.oids.is_empty(), |c| c.estimated != 0)
                        };
                        s.result = nonempty.then_some(r);
                        Ok(V::Bool(nonempty))
                    }
                    "clearParameters" if s.prepared => Ok(V::Null),
                    "getResultSet" => {
                        let Some(result) = &s.result else { return Ok(V::Null); };
                        let rows = result.borrow();
                        rows.join.open()?;
                        Ok(V::Handle(Self::Rows(Arc::new(SnapshotCell::new(rows.clone())))))
                    }
                    _ => {
                        // Looking up a prepared-only method inspects the same
                        // statement. Never re-enter its mutex while dispatching.
                        drop(s);
                        Err(self.method_error(method))
                    }
                }
            }
            Self::Rows(r) => {
                // Unknown methods are catchable KS errors. Storage failures
                // below remain host failures and must not be swallowed.
                if method == "toString" { return Ok(V::Null); }
                if !row_method(method) {
                    return Err(api_error(7010, "Object doesn't have '' method"));
                }
                // All operands have already been evaluated by KS. Only the
                // first is consumed by a getter or an absolute movement.
                let args = if row_getter(method) || matches!(method,
                    "absolute" | "_isExistOID" | "_searchByPrefix") {
                    &args[..args.len().min(1)]
                } else { &[] };
                let mut r = r.borrow_mut();
                let connection = r.connection.borrow();
                // Native retains the result's positions and OIDs after a
                // Volume is detached. Reading a field/object still requires
                // its volume, even when that field was materialized earlier.
                let mount_changed = database.is_some() && connection.mount_revision() != r.mount_revision;
                let identity_getter = (mount_changed || (r.cells.is_empty() && r.projection.has_fields()))
                    && matches!(method, "getInt" | "_getInt")
                    && r.projection.index(args).ok().flatten()
                        .is_some_and(|col| r.projection.0[col] == Column::Oid);
                if let Some(database) = database.filter(|_| mount_changed && !identity_getter) {
                    let position = if row_getter(method) { r.position } else { -1 };
                    if position >= 0 {
                        if let Some(oid) = r.oid_at(position)? {
                            if database.read(connection.scope, oid)?.is_none() { return Err(api_error(603, "")); }
                        }
                    }
                }
                if let Some(database) = database.filter(|_| !identity_getter) {
                    Self::prepare_row(&mut r, method, database, &connection)?;
                    if let Some((generation, record)) = edited {
                        if generation == r.generation && r.cells.is_empty() {
                            if let (Some(row), Some(area), Some(fields)) =
                                (r.oid_at(r.position)?, r.current_area(), &r.cursor_fields)
                            {
                                r.row_cache = Some(database.project_record(row, area, fields, &record)?);
                                r.record = Some(record);
                            }
                        }
                    }
                }
                if method == "close" && args.is_empty() {
                    // Native JDBCResult.close returns False and keeps this
                    // cursor usable. Rust releases its data with the last Rc.
                    return Ok(V::Bool(false));
                }
                if r.closed || connection.closed {
                    return Err("SQL result/connection closed".into());
                }
                if matches!(method, "next" | "prev" | "absolute" | "getSize" | "_getEstimatedSize") {
                    r.join.check_comparison()?;
                }
                if r.expressions && row_getter(method) {
                    if let Some(index) = r.projection.index(args)? {
                        if let Column::Expression(expression) = &r.projection.0[index] {
                            let Some(oid) = r.oid_at(r.position)? else { return Ok(V::Null); };
                            return expression.get(method, oid, connection.scope, database);
                        }
                    }
                }
                match method {
                    "isBeforeFirst" => Ok(V::Bool(r.before_first())),
                    "isAfterLast" => Ok(V::Bool(r.after_last()?)),
                    "isEmpty" => Ok(V::Bool(r.len()? == 0)),
                    "getSize" if args.is_empty() => Ok(V::Number(r.len()? as f64)),
                    "_searchByPrefix" => {
                        let text = match args {
                            [] | [Arg::Null] => "",
                            [Arg::String(text)] => text,
                            _ => return Err(api_error(7002, "")),
                        };
                        let found = r.prefix_position(
                            database.ok_or("SQL name search requires a database")?,
                            connection.scope, text,
                        )?;
                        let new_position = match found { Some(at) => at, None => r.len()? as i64 };
                        r.seek(new_position);
                        r.prefix_miss = found.is_none();
                        Ok(V::Number(found.map_or(u32::MAX as f64, |at| at as f64)))
                    }
                    "_isExistOID" => match args {
                        [Arg::Integer(n)] => Ok(V::Bool(r.contains_oid(*n as u32)?)),
                        _ => Err(api_error(7002, "")),
                    },
                    // The K5 methods exist but return undefined, including
                    // findColumn for a name present in the projection.
                    "findColumn" | "clearWarnings" => Ok(V::Null),
                    // JDBCResult::beforeFirst.
                    // Rewind this result; do not rerun the query or close it.
                    "beforeFirst" if args.is_empty() => {
                        r.seek(-1);
                        Ok(V::Null)
                    }
                    "afterLast" if args.is_empty() => {
                        let end = r.len()? as i64;
                        r.seek(end);
                        Ok(V::Null)
                    }
                    "absolute" | "next" | "prev" => {
                        let p = if method == "next" && args.is_empty() {
                            r.position + 1
                        } else if method == "prev" && args.is_empty() {
                            if r.ordered_unpositioned {
                                return Err(api_error(609, "Index out of range"));
                            }
                            r.position - 1
                        } else if method == "absolute" {
                            let [Arg::Integer(n)] = args else {
                                return Err(api_error(7002, ""));
                            };
                            // Native JDBCResult::absolute clamps a negative
                            // absolute index to the first row. prev/beforeFirst
                            // still allow the position before that row.
                            (*n as i64).max(0)
                        } else {
                            return Err("invalid cursor arguments".into());
                        };
                        // Movement saturates at the two boundary positions.
                        // Repeated prev/next cannot move further into a gap.
                        let found = r.oid_at(p)?.is_some();
                        let at = if found { p } else if p < 0 { -1 } else { r.len()? as i64 };
                        r.seek(at);
                        Ok(V::Bool(found))
                    }
                    "getAsciiStream" | "getStream" | "_getStream" => {
                        let Some(col) = r.projection.index(args)? else {
                            return Ok(V::Null);
                        };
                        let Some(oid) = r.oid_at(r.position)? else { return Ok(V::Null); };
                        let all = method == "_getStream";
                        let cell = r.cell(col);
                        if cell.is_some_and(ColumnValues::is_empty) {
                            return Ok(if all { V::Null } else { V::EmptyStream });
                        }
                        if let Some(ColumnValues::StreamRef { oid, field, kind, .. }) = cell {
                            return Ok(V::FieldStream {
                                oid: *oid, scope: connection.scope, field: *field, kind: *kind,
                                all, image: r.record.clone(),
                            });
                        }
                        if all { return Ok(V::Null); }
                        if r.projection.0[col] != Column::Annotation {
                            return Err(super::sql_values::conversion("Stream"));
                        }
                        let id = match cell { Some(ColumnValues::IdentityOid(id)) => *id, _ => oid };
                        Ok(V::Annotation(id, connection.scope))
                    }
                    "getDate" | "_getDate" | "getLongDouble" | "_getLongDouble" => {
                        let Some(col) = r.projection.index(args)? else { return Ok(V::Null); };
                        let Some(oid) = r.oid_at(r.position)? else { return Ok(V::Null); };
                        let array = method.starts_with('_');
                        let date = method.ends_with("Date");
                        let conversion = || super::sql_values::conversion(if date { "Date" } else { "Long double" });
                        if !r.projection.0[col].is_field() {
                            if array { return Ok(V::Null); }
                            if date { return Err(conversion()); }
                            let number = r.integer_column(col, oid).ok_or_else(conversion)?;
                            return Ok(V::NumericExpression(super::sql_values::decimal(&number.to_string())?, false));
                        }
                        let cell = r.cell(col).ok_or("SQL typed column missing")?;
                        if cell.is_empty() { return Ok(V::Null); }
                        Ok(match cell {
                            ColumnValues::Dates(v) | ColumnValues::Timestamps(v) if date => {
                                if array { V::DateArray(v.clone()) } else { V::Date(*v.last().unwrap()) }
                            }
                            ColumnValues::Decimals(v) if !date => {
                                if array { V::DecimalArray(v.clone()) } else { V::Decimal(*v.last().unwrap()) }
                            }
                            _ if array => V::Null,
                            ColumnValues::Links(v) if !date =>
                                V::NumericExpression(super::sql_values::decimal(&v.last().unwrap().to_string())?, false),
                            ColumnValues::Strings(v) if !date =>
                                V::NumericExpression(super::sql_values::decimal(v.last().unwrap())?, false),
                            _ => return Err(conversion()),
                        })
                    }
                    "getString" | "_getString" => {
                        // Names or one-based integer ordinals.
                        // Lookup by name throws on an unknown name; lookup by position returns
                        // null for an invalid ordinal or a cursor outside a row.
                        let col = r.projection.index(args)?;
                        let Some(col) = col else {
                            return Ok(V::Null);
                        };
                        let Some(oid) = r.oid_at(r.position)? else { return Ok(V::Null); };
                        if !r.projection.0[col].is_field() {
                            if method == "_getString" { return Ok(V::Null); }
                            return r.integer_column(col, oid)
                                .map(|n| V::String(n.to_string()))
                                .ok_or_else(|| super::sql_values::conversion("String"));
                        }
                        let cell = r.cell(col).ok_or("SQL result column data missing")?;
                        if cell.is_empty() { return Ok(V::Null); }
                        if method == "_getString" {
                            return Ok(match cell {
                                ColumnValues::Strings(v) => V::StringArray(v.clone()),
                                _ => V::Null,
                            });
                        }
                        // Scalar getters select the last occurrence. Do not
                        // stringify a whole list of links to return just one.
                        Ok(V::String(match cell {
                            ColumnValues::Strings(v) => v.last().unwrap().clone(),
                            ColumnValues::Links(v) => (*v.last().unwrap() as i32).to_string(),
                            ColumnValues::Decimals(v) =>
                                super::runtime::decimal::SqlNumber::from_native(v.last().unwrap())?.ks_text(),
                            ColumnValues::Timestamps(v) => {
                                let p = v.last().unwrap().as_date().parts();
                                format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:02}",
                                    p[0], p[1] + 1, p[2], p[3], p[4], p[5], p[6] / 10)
                            }
                            _ => return Err(super::sql_values::conversion("String")),
                        }))
                    }
                    "getObject" | "_getObject" => {
                        let Some(col) = r.projection.index(args)? else {
                            return Ok(V::Null);
                        };
                        let Some(oid) = r.oid_at(r.position)? else {
                            return Ok(V::Null);
                        };
                        // The plural getter collects only values physically
                        // stored with the requested type, with no conversions.
                        // OBJECT in this projection is a computed identity,
                        // not an object-valued field. All available DB4 cell
                        // kinds here are scalar, stream or reference values.
                        if method == "_getObject" {
                            return Ok(V::Null);
                        }
                        if r.projection.0[col] == Column::Object {
                            let oid = match r.cell(col) {
                                Some(ColumnValues::IdentityOid(id)) => *id,
                                _ => oid,
                            };
                            // For an OBJECT-only query, even next() needs
                            // only the OID. Read on the first actual getter.
                            // A report already has a pinned read view.
                            if r.record.is_none() && r.cells.is_empty()
                                && !(connection.scope == 0 && crate::db::writer::report::active())
                            {
                                if let Some(host) = database {
                                    let (doc, version) = host.read_versioned(connection.scope, oid)?
                                        .ok_or_else(|| api_error(603, ""))?;
                                    r.record = Some(Arc::new(doc));
                                    r.revision = version;
                                }
                            }
                            return Ok(V::Object(oid, connection.scope, r.record.clone(), r.revision, r.generation));
                        }
                        // Native getObject converts only a single scalar value.
                        // OIDs and links are not implicitly opened as documents.
                        let conversion = || api_error(668,
                            "Ошибка выполнения SQL 22018 \nНевозможное преобразование: Object");
                        if !r.projection.0[col].is_field() {
                            return Err(conversion());
                        }
                        Ok(match r.cell(col).ok_or("SQL result column data missing")? {
                            ColumnValues::Strings(v) if v.len() <= 1 =>
                                v.first().cloned().map(V::String).unwrap_or(V::Null),
                            ColumnValues::Dates(v) | ColumnValues::Timestamps(v) if v.len() <= 1 =>
                                v.first().copied().map(V::Date).unwrap_or(V::Null),
                            ColumnValues::Links(v) if v.is_empty() => V::Null,
                            ColumnValues::Decimals(v) if v.len() <= 1 =>
                                v.first().copied().map(V::Decimal).unwrap_or(V::Null),
                            ColumnValues::StreamRef { present: false, .. } => V::Null,
                            _ => return Err(conversion()),
                        })
                    }
                    "getInt" | "_getInt" => {
                        let Some(col) = r.projection.index(args)? else { return Ok(V::Null); };
                        let Some(oid) = r.oid_at(r.position)? else { return Ok(V::Null); };
                        let array = method == "_getInt";
                        let conversion = || super::sql_values::conversion("Number");
                        if r.projection.0[col].is_field() {
                            let cell = r.cell(col).ok_or("SQL result column data missing")?;
                            if cell.is_empty() { return Ok(V::Null); }
                            return Ok(match cell {
                                ColumnValues::Links(v) if array => V::IntArray(v.iter().map(|n| *n as i32).collect()),
                                ColumnValues::Links(v) => V::Number(*v.last().unwrap() as f64),
                                _ if array => V::Null,
                                ColumnValues::Strings(v) => V::Number(super::sql_values::integer(v.last().unwrap()) as f64),
                                ColumnValues::Decimals(v) => V::Number(
                                    super::sql_values::long_double_integer(v.last().unwrap()) as f64),
                                _ => return Err(conversion()),
                            });
                        }
                        if let Some(n) = r.integer_column(col, oid) {
                            return Ok(if array { V::IntArray(vec![n as i32]) } else { V::Number(n as f64) });
                        }
                        if array { return Ok(V::Null); }
                        Err(conversion())
                    }
                    "_getEstimatedSize" if args.is_empty() => Ok(V::Number(
                        r.lazy.as_ref().map_or(r.oids.len(), |c| c.estimated) as f64,
                    )),
                    _ => Err(format!("unsupported result method: {method}")),
                }
            }
            _ => Err(self.method_error(method)),
        }
    }
}
