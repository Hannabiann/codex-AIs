//! KS SQL handles, independent result cursors and native getter conversions.
use std::sync::Arc;
use super::shared_cell::SnapshotCell;
use super::date::SqlDate;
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
    pub(crate) fn bound_list(&self) -> Option<BoundList> {
        match self {Self::Statement(s)=>s.inspect(|s| s.bound_list.clone()),_=>None}
    }
    pub(crate) fn list_snapshot(&self) -> Result<(u32,u16,Vec<u32>),String> {
        let Self::Rows(r)=self else{return Err("Expected SQL result list".into());};
        let r = r.borrow();
        let (closed, connection, area) = (r.closed, r.connection.clone(), r.area);
        let (connection_closed, scope) = connection.inspect(|c| (c.closed, c.scope));
        if closed || connection_closed { return Err("SQL result closed".into()); }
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
    closed: bool,
    result: Option<Arc<SnapshotCell<Rows>>>,
    bound_list: Option<BoundList>,
    execution_error: Option<String>,
}
#[derive(Clone,Debug)]
pub struct BoundList { pub scope:u32, pub area:u16, pub ids:std::sync::Arc<Vec<u32>> }
#[derive(Clone, Debug)]
pub struct Rows {
    pub area: Option<u16>,
    connection: Arc<SnapshotCell<Connection>>,
    oids: Arc<Vec<u32>>,
    projection: Projection,
    cells: Arc<Vec<Vec<ColumnValues>>>,
    row_cache: Option<(usize, Vec<ColumnValues>)>,
    cursor_fields: Option<Vec<Option<(u16, u16)>>>,
    cursor_window: Option<(usize, usize)>,
    pub fulltext: Arc<crate::db::free_text::ResultData>,
    position: i64,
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
    fn cell(&self, col: usize) -> Option<&ColumnValues> {
        self.cells
            .get(self.position as usize)
            .and_then(|row| row.get(col))
            .or_else(|| {
                self.row_cache
                    .as_ref()
                    .filter(|(position, _)| *position == self.position as usize)
                    .and_then(|(_, row)| row.get(col))
            })
    }
}
pub enum Arg<'a> {
    List(BoundList),
    Null,
    Database(u32),
    String(&'a str),
    Number(f64),
}
pub enum ResultValue {
    Null,
    Bool(bool),
    Number(f64),
    Object(u32, u32),
    Annotation(u32, u32),
    FieldStream(u32, u32, u16, u16, bool),
    FieldStreams(u32, u32, u16, u16),
    String(String),
    IntArray(Vec<i32>),
    StringArray(Vec<String>),
    Date(SqlDate),
    DateArray(Vec<SqlDate>),
    Decimal([u8; 34]),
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
    // AS changes the result label only. Binding, sorting and lazy reads
    // must continue to use the physical field or pseudo-column.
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
            [Arg::String(name)] => self
                .0
                .iter()
                .enumerate()
                .position(|(i, c)| self.1.get(i).and_then(Option::as_deref)
                    .unwrap_or_else(|| c.name()) == *name)
                .map(Some)
                .ok_or_else(|| api_error(668, &format!("Ошибка выполнения SQL 42S22 \nНесуществующее поле: {name}"))),
            [Arg::Number(n)]
                if n.is_finite()
                    && n.fract() == 0.0
                    && *n >= i32::MIN as f64
                    && *n <= i32::MAX as f64 =>
            {
                Ok(if *n >= 1.0 && *n <= self.0.len() as f64 {
                    Some(*n as usize - 1)
                } else {
                    None
                })
            }
            _ => Err("SQL getter requires a column name or integer ordinal".into()),
        }
    }
}
#[derive(Debug, Default)]
pub struct QueryData {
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
pub(super) fn api_error(code: u32, text: &str) -> String {
    format!("\0JDBC:{code}:{text}")
}
pub(super) fn error_parts(error: &str) -> Option<(u32, &str)> {
    let (code, text) = error.strip_prefix("\0JDBC:")?.split_once(':')?;
    Some((code.parse().ok()?, text))
}

pub fn script_query(sql: &str) -> Result<ScriptQuery, String> {
    let result = super::sql::parse(sql).or_else(|error| {
        super::sql_join::parse(sql)?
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
        if !matches!(
            method,
            "getString"
                | "_getString"
                | "getDate"
                | "_getDate"
                | "getTimestamp"
                | "getLongDouble"
                | "_getLongDouble"
                | "getInt"
                | "_getInt"
                | "getObject"
                | "getAsciiStream"
                | "getStream"
                | "_getStream"
        ) {
            return Ok(());
        }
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
        if r.row_cache.as_ref().is_some_and(|(p, _)| *p == position) {
            return Ok(());
        }
        let scope = connection.scope;
        if !r
            .cursor_window
            .is_some_and(|(start, end)| (start..end).contains(&position))
        {
            let start = position / 1024 * 1024;
            let end = (start + 1024).min(r.oids.len());
            host.prepare_cursor(scope, &r.oids[start..end])?;
            r.cursor_window = Some((start, end));
        }
        let area_id = r.area.ok_or("SQL cursor area missing")?;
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
            r.cursor_fields = Some(fields);
        }
        let row = host.project_row(
            scope,
            r.oids[position],
            area_id,
            r.cursor_fields.as_ref().unwrap(),
        )?;
        r.row_cache = Some((position, row));
        Ok(())
    }
    pub(crate) fn call_with_database(
        &self,
        method: &str,
        args: &[Arg<'_>],
        query: &dyn Fn(u32, &str) -> Result<QueryData, String>,
        database: Option<&dyn super::database::DatabaseHost>,
    ) -> Result<ResultValue, String> {
        use ResultValue as V;
        match self {
            Self::Manager
                if method == "getConnection"
                    && (args.is_empty() || matches!(args, [Arg::Null] | [Arg::Database(_)])) =>
            {
                Ok(V::Handle(Self::Connection(Arc::new(SnapshotCell::new(
                    Connection {
                        closed: false,
                        shared_scope: None,
                        scope: if let [Arg::Database(id)] = args {
                            *id
                        } else {
                            0
                        },
                    },
                )))))
            }
            Self::Connection(c) => {
                if method == "close" && args.is_empty() {
                    // JDBCConnection has no close method in kodweb 5.3.
                    return Err(api_error(7010, ""));
                }
                if c.borrow().closed {
                    return Err("SQL connection closed".into());
                }
                if method == "prepareStatement" {
                    if let [Arg::String(sql), rest @ ..] = args {
                        let bound_list=match rest {
                            []|[Arg::Null]=>None,
                            [Arg::List(list)] if list.scope==c.borrow().scope=>Some(list.clone()),
                            _=>return Err("SQL list belongs to a different database or has invalid arguments".into()),
                        };
                        let execution_error = super::sql_errors::prepare(sql, database, c.borrow().scope)?;
                        return Ok(V::Handle(Self::Statement(Arc::new(SnapshotCell::new(
                            Statement {
                                connection: c.clone(),
                                sql: (*sql).to_owned(),
                                closed: false,
                                result: None,
                                bound_list,
                                execution_error,
                            },
                        )))));
                    }
                }
                Err(format!("unsupported connection method/arguments: {method}"))
            }
            Self::Statement(s) => {
                let mut s = s.borrow_mut();
                if method == "close" && args.is_empty() {
                    return Err(api_error(7010, ""));
                }
                if s.closed || s.connection.borrow().closed {
                    return Err("SQL statement/connection closed".into());
                }
                if !args.is_empty() {
                    return Err("prepared statement method expects no arguments".into());
                }
                match method {
                    "execute" | "executeQuery" => {
                        if let Some(error) = &s.execution_error { return Err(error.clone()); }
                        let scope = s.connection.borrow().scope;
                        let lazy = if s.bound_list.is_none() {
                            database.map(|host| host.object_cursor(scope, &s.sql)).transpose()?.flatten()
                        } else { None };
                        let QueryData {
                            area,
                            oids,
                            cells,
                            fulltext,
                        } = if let Some(cursor) = &lazy {
                            QueryData { area: Some(cursor.area), ..Default::default() }
                        } else { query(scope, &s.sql).map_err(|e| super::sql_errors::execution_error(e, &s.sql))? };
                        let mut projection = script_query(&s.sql)?.projection;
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
                        let r = Arc::new(SnapshotCell::new(Rows {
                            mount_revision: s.connection.borrow().mount_revision(),
                            area,
                            connection: s.connection.clone(),
                            oids: Arc::new(oids),
                            cells: Arc::new(cells),
                            row_cache: None,
                            cursor_fields: None,
                            cursor_window: None,
                            fulltext: Arc::new(fulltext),
                            projection,
                            position: -1,
                            lazy,
                            closed: false,
                        }));
                        // Membership is already known. Do not sort/read a row
                        // merely to answer execute() or _getEstimatedSize().
                        let nonempty = {
                            let rows = r.borrow();
                            rows.lazy.as_ref().map_or(!rows.oids.is_empty(), |c| c.estimated != 0)
                        };
                        // Native getResultSet returns undefined after an empty
                        // execute. Do not retain the previous successful result.
                        s.result = nonempty.then(|| r.clone());
                        Ok(if method == "execute" {
                            V::Bool(nonempty)
                        } else {
                            V::Handle(Self::Rows(Arc::new(SnapshotCell::new(r.borrow().clone()))))
                        })
                    }
                    "getResultSet" => Ok(s
                        .result
                        .clone()
                        .map(|r| V::Handle(Self::Rows(Arc::new(SnapshotCell::new(r.borrow().clone())))))
                        .unwrap_or(V::Null)),
                    _ => Err(format!("unsupported statement method: {method}")),
                }
            }
            Self::Rows(r) => {
                // Native JDBCResult has no getTimestamp method. Dates and
                // timestamps are read with getDate; reject before touching rows.
                if method == "getTimestamp" {
                    return Err(api_error(7010, "Object doesn't have '' method"));
                }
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
                    let position = match method {
                        "getString"|"_getString"|"getDate"|"_getDate"|"getTimestamp"|
                        "getLongDouble"|"_getLongDouble"|"getInt"|"_getInt"|"getObject"|
                        "getAsciiStream"|"getStream"|"_getStream" => r.position,
                        _ => -1,
                    };
                    if position >= 0 {
                        if let Some(oid) = r.oid_at(position)? {
                            if database.read(connection.scope, oid)?.is_none() { return Err(api_error(603, "")); }
                        }
                    }
                }
                if let Some(database) = database.filter(|_| !identity_getter) {
                    Self::prepare_row(&mut r, method, database, &connection)?;
                }
                if method == "close" && args.is_empty() {
                    // Native JDBCResult.close returns False and keeps this
                    // cursor usable. Rust releases its data with the last Rc.
                    return Ok(V::Bool(false));
                }
                if r.closed || connection.closed {
                    return Err("SQL result/connection closed".into());
                }
                match method {
                    "isBeforeFirst" => Ok(V::Bool(r.position < 0)),
                    "isAfterLast" => Ok(V::Bool(r.position >= 0 && r.oid_at(r.position)?.is_none())),
                    "_isExistOID" => match args {
                        [Arg::Number(n)] => Ok(V::Bool(r.contains_oid(*n as u32)?)),
                        _ => Err(api_error(7002, "")),
                    },
                    // The K5 methods exist but return undefined, including
                    // findColumn for a name present in the projection.
                    "findColumn" | "clearWarnings" => Ok(V::Null),
                    // JDBCResult::beforeFirst.
                    // Rewind this result; do not rerun the query or close it.
                    "beforeFirst" if args.is_empty() => {
                        r.position = -1;
                        Ok(V::Null)
                    }
                    "afterLast" if args.is_empty() => {
                        r.position = r.len()? as i64;
                        Ok(V::Null)
                    }
                    "absolute" | "next" | "prev" => {
                        let p = if method == "next" && args.is_empty() {
                            r.position + 1
                        } else if method == "prev" && args.is_empty() {
                            r.position - 1
                        } else if method == "absolute" {
                            let [Arg::Number(n)] = args else {
                                return Err("absolute requires one row index".into());
                            };
                            if !n.is_finite() || n.fract() != 0.0 || n.abs() > i32::MAX as f64 {
                                return Err("invalid row index".into());
                            }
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
                        r.position = if found { p } else if p < 0 { -1 } else { r.len()? as i64 };
                        Ok(V::Bool(found))
                    }
                    "getAsciiStream" | "getStream" | "_getStream" => {
                        let Some(col) = r.projection.index(args)? else {
                            return Ok(V::Null);
                        };
                        if r.oid_at(r.position)?.is_none() {
                            return Ok(V::Null);
                        }
                        if let Some(ColumnValues::StreamRef { oid, field, kind, .. }) = r.cell(col) {
                            if method == "_getStream" {
                                return Ok(V::FieldStreams(*oid, r.connection.borrow().scope, *field, *kind));
                            }
                            return Ok(V::FieldStream(
                                *oid,
                                r.connection.borrow().scope,
                                *field,
                                *kind,
                                method == "getAsciiStream",
                            ));
                        }
                        if method != "getAsciiStream" || r.projection.0[col] != Column::Annotation {
                            return Err(format!("{method} requires a stream field column"));
                        }
                        if r.position < 0 {
                            return Ok(V::Null);
                        }
                        Ok(r.oid_at(r.position)?
                            .map(|oid| {
                                let oid = match r.cell(col) {
                                    Some(ColumnValues::IdentityOid(id)) => *id,
                                    _ => oid,
                                };
                                V::Annotation(oid, r.connection.borrow().scope)
                            })
                            .unwrap_or(V::Null))
                    }
                    "getDate" | "_getDate" | "getLongDouble" | "_getLongDouble" => {
                        let Some(col) = r.projection.index(args)? else { return Ok(V::Null); };
                        let Some(oid) = r.oid_at(r.position)? else { return Ok(V::Null); };
                        let array = method.starts_with('_');
                        let date = method.ends_with("Date");
                        let conversion = || super::sql_values::conversion(if date { "Date" } else { "Long double" });
                        if !r.projection.0[col].is_field() {
                            if array { return Ok(V::Null); }
                            let number = match r.projection.0[col] {
                                Column::Oid if !date => match r.cell(col) {
                                    Some(ColumnValues::IdentityOid(id)) => *id,
                                    _ => oid,
                                },
                                Column::FreeTextRank if !date => r.fulltext.ranks.get(&oid).copied().unwrap_or(0),
                                _ => return Err(conversion()),
                            };
                            return Ok(V::Decimal(super::sql_values::decimal(&number.to_string())?));
                        }
                        let cell = r.cell(col).ok_or("SQL typed column missing")?;
                        if cell.is_empty() { return Ok(V::Null); }
                        Ok(match cell {
                            ColumnValues::Dates(v) | ColumnValues::Timestamps(v) if date => {
                                if array { V::DateArray(v.clone()) } else { V::Date(*v.last().unwrap()) }
                            }
                            ColumnValues::Decimals(v) if !date => {
                                if array { V::DecimalArray(v.clone()) } else { V::Decimal(v[0]) }
                            }
                            _ if array => V::Null,
                            ColumnValues::Links(v) if !date =>
                                V::Decimal(super::sql_values::decimal(&v.last().unwrap().to_string())?),
                            ColumnValues::Strings(v) if !date =>
                                V::Decimal(super::sql_values::decimal(v.last().unwrap())?),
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
                        if r.oid_at(r.position)?.is_none() { return Ok(V::Null); }
                        if !r.projection.0[col].is_field() {
                            if r.projection.0[col] == Column::Oid {
                                let oid = r.oid_at(r.position)?.map(|oid| {
                                    match r.cell(col) { Some(ColumnValues::IdentityOid(id)) => *id, _ => oid }
                                });
                                return Ok(match (method, oid) {
                                    ("_getString", _) => V::Null,
                                    (_, Some(oid)) => V::String(oid.to_string()),
                                    _ => V::Null,
                                });
                            }
                            if method == "_getString" { return Ok(V::Null); }
                            return Err(super::sql_values::conversion("String"));
                        }
                        if r.oid_at(r.position)?.is_none() {
                            return Ok(V::Null);
                        }
                        let cell = r.cell(col).ok_or("SQL result column data missing")?;
                        let converted;
                        let values = match cell {
                            ColumnValues::StreamRef { present: false, .. } => return Ok(V::Null),
                            ColumnValues::Decimals(v) if v.is_empty() => return Ok(V::Null),
                            ColumnValues::Strings(v) => v,
                            ColumnValues::Links(v) => {
                                if method == "_getString" { return Ok(V::Null); }
                                converted = v.iter().map(u32::to_string).collect::<Vec<_>>();
                                &converted
                            }
                            ColumnValues::Dates(v) => {
                                if method == "_getString" || v.is_empty() { return Ok(V::Null); }
                                return Err(api_error(668,
                                    "Ошибка выполнения SQL 22018 \nНевозможное преобразование: String"));
                            }
                            ColumnValues::Timestamps(v) => {
                                if method == "_getString" { return Ok(V::Null); }
                                converted = v
                                    .iter()
                                    .map(|value| {
                                        let p = value.as_date().parts();
                                        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:02}",
                                            p[0], p[1] + 1, p[2], p[3], p[4], p[5], p[6] / 10)
                                    })
                                    .collect::<Vec<_>>();
                                &converted
                            }
                            _ => return Err("getString requires a convertible field column".into()),
                        };
                        Ok(if method == "_getString" {
                            if values.is_empty() {
                                V::Null
                            } else {
                                V::StringArray(values.clone())
                            }
                        } else {
                            // Native scalar strings and links expose the final stored
                            // occurrence; _getString preserves string occurrences,
                            // but is null for link and Timestamp columns.
                            let value = if matches!(cell, ColumnValues::Strings(_) | ColumnValues::Links(_)) {
                                values.last()
                            } else {
                                values.first()
                            };
                            value.cloned().map(V::String).unwrap_or(V::Null)
                        })
                    }
                    "getObject" => {
                        let Some(col) = r.projection.index(args)? else {
                            return Ok(V::Null);
                        };
                        let Some(oid) = r.oid_at(r.position)? else {
                            return Ok(V::Null);
                        };
                        if r.projection.0[col] == Column::Object {
                            let oid = match r.cell(col) {
                                Some(ColumnValues::IdentityOid(id)) => *id,
                                _ => oid,
                            };
                            return Ok(V::Object(oid, r.connection.borrow().scope));
                        }
                        if r.projection.0[col] == Column::FreeTextRank {
                            return Ok(V::Number(r.fulltext.ranks.get(&oid).copied().unwrap_or(0) as f64));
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
                            ColumnValues::Decimals(v) if v.is_empty() => V::Null,
                            ColumnValues::StreamRef { present: false, .. } => V::Null,
                            _ => return Err(conversion()),
                        })
                    }
                    "getInt" | "_getInt" => {
                        let Some(col) = r.projection.index(args)? else { return Ok(V::Null); };
                        let Some(mut oid) = r.oid_at(r.position)? else { return Ok(V::Null); };
                        if let Some(ColumnValues::IdentityOid(joined)) = r.cell(col) { oid = *joined; }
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
                                _ => return Err(conversion()),
                            });
                        }
                        if r.projection.0[col] == Column::Oid {
                            return Ok(if array { V::IntArray(vec![oid as i32]) } else { V::Number(oid as f64) });
                        }
                        if array { return Ok(V::Null); }
                        if r.projection.0[col] == Column::FreeTextRank {
                            return Ok(V::Number(r.fulltext.ranks.get(&oid).copied().unwrap_or(0) as f64));
                        }
                        Err(conversion())
                    }
                    "_getEstimatedSize" if args.is_empty() => Ok(V::Number(
                        r.lazy.as_ref().map_or(r.oids.len(), |c| c.estimated) as f64,
                    )),
                    _ => Err(format!("unsupported result method: {method}")),
                }
            }
            _ => Err(format!(
                "unsupported DriverManager method/arguments: {method}"
            )),
        }
    }
}
