//! KS SQL handles, independent result cursors and native getter conversions.
use std::sync::Arc;
use super::shared_cell::SnapshotCell;
#[derive(Clone, Debug)]
pub enum Handle {
    Manager,
    Connection(Arc<SnapshotCell<Connection>>),
    Statement(Arc<SnapshotCell<Statement>>),
    Rows(Arc<SnapshotCell<Rows>>),
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Missing;
    impl super::super::database::DatabaseHost for Missing {
        fn create(&mut self)->Result<u32,String>{unreachable!()}
        fn open(&mut self,_:u32,_:&str,_:&[bool])->Result<super::super::database::Volume,super::super::runtime::OpenError>{unreachable!()}
        fn remove(&mut self,_:u32,_:u32)->Result<(),String>{unreachable!()}
        fn volumes(&self,_:u32)->Result<Vec<super::super::database::Volume>,String>{Ok(vec![])}
        fn schema(&self,_:u32)->Result<crate::db::schema::Schema,String>{Ok(Default::default())}
        fn read(&self,_:u32,_:u32)->Result<Option<crate::db::fields::Record>,String>{Ok(None)}
        fn attribute(&self,_:u32,_:u32,_:&str)->Result<u16,String>{unreachable!()}
        fn query(&self,_:u32,_:&str)->Result<Vec<u32>,String>{unreachable!()}
    }
    #[test]
    fn materialized_cursor_cannot_read_a_released_volume() {
        let scope=Arc::new(std::sync::Mutex::new(super::super::database::SharedScope {
            id:9,root:Default::default(),revision:1,mounts:vec![],
        }));
        let lease=Arc::new(super::super::database::VolumeLease {id:1,scope:Arc::downgrade(&scope)});
        let c=Handle::Connection(Arc::new(SnapshotCell::new(Connection {closed:false,scope:9,shared_scope:Some(scope.clone())})));
        let s=handle(c.call("prepareStatement", &[Arg::String("SELECT OID FROM fixture".into())], &query).unwrap());
        s.call("execute", &[], &query).unwrap();
        let r=handle(s.call("getResultSet", &[], &query).unwrap());
        assert!(matches!(r.call_with_database("next", &[], &query, Some(&Missing)).unwrap(), ResultValue::Bool(true)));
        drop(lease);
        let Err(error)=r.call_with_database("getInt", &[Arg::Number(1.0)], &query, Some(&Missing)) else { panic!("released volume must fail"); };
        assert_eq!(error_parts(&error),Some((603,"")));
        assert_eq!(scope.lock().unwrap().revision,2);
    }
    fn handle(value: ResultValue) -> Handle {
        match value { ResultValue::Handle(h) => h, _ => panic!("expected handle") }
    }
    fn query(_: u32, _: &str) -> Result<QueryData, String> {
        Ok(QueryData { area: Some(1), oids: vec![17], cells: vec![vec![
            ColumnValues::Identity, ColumnValues::Identity,
            ColumnValues::Strings(vec!["single".into()]),
            ColumnValues::Strings(vec!["first".into(), "last".into()]),
            ColumnValues::Dates(vec![100.0, 200.0]),
            ColumnValues::Strings(Vec::new()), ColumnValues::Links(vec![9]),
            ColumnValues::StreamRef { oid:17, field:7, kind:8, present:false },
        ]], ..Default::default() })
    }
    fn setup() -> (Handle, Handle, Handle) {
        let c = handle(Handle::Manager.call("getConnection", &[], &query).unwrap());
        let s = handle(c.call("prepareStatement", &[Arg::String(
            "SELECT OBJECT, OID, \"single\", \"multi\", \"dates\", \"empty\", \"link\", \"binary\" FROM \"test\"".into())], &query).unwrap());
        s.call("execute", &[], &query).unwrap();
        let r = handle(s.call("getResultSet", &[], &query).unwrap());
        (c,s,r)
    }
    #[test]
    fn independent_results_share_bulk_data_and_survive_execute_and_close() {
        let (c,s,r) = setup();
        let r2 = handle(s.call("getResultSet", &[], &query).unwrap());
        if let (Handle::Rows(a), Handle::Rows(b)) = (&r, &r2) {
            assert!(!Arc::ptr_eq(a,b));
            assert!(Arc::ptr_eq(&a.borrow().oids,&b.borrow().oids));
            assert!(Arc::ptr_eq(&a.borrow().cells,&b.borrow().cells));
            assert!(Arc::ptr_eq(&a.borrow().fulltext,&b.borrow().fulltext));
        } else { panic!("expected rows"); }
        assert!(matches!(r.call("next", &[], &query).unwrap(), ResultValue::Bool(true)));
        assert!(matches!(r2.call("getObject", &[Arg::Number(3.0)], &query).unwrap(), ResultValue::Null));
        s.call("execute", &[], &query).unwrap();
        for _ in 0..2 {
            assert!(matches!(r.call("close", &[], &query).unwrap(), ResultValue::Bool(false)));
            assert!(matches!(r.call("getObject", &[Arg::Number(3.0)], &query).unwrap(), ResultValue::String(v) if v=="single"));
        }
        for h in [&s,&c] {
            let Err(e) = h.call("close", &[], &query) else { panic!("native method absent"); };
            assert_eq!(error_parts(&e),Some((7010,"")));
        }
        assert!(matches!(r2.call("next", &[], &query).unwrap(), ResultValue::Bool(true)));
        assert!(matches!(r2.call("getObject", &[Arg::Number(1.0)], &query).unwrap(), ResultValue::Object(17,0)));
    }
    #[test]
    fn typed_object_getters_preserve_missing_values_and_native_conversion_errors() {
        let (_,_,r) = setup();
        r.call("next", &[], &query).unwrap();
        for n in [0,6,8] {
            assert!(matches!(r.call("getObject", &[Arg::Number(n as f64)], &query).unwrap(),ResultValue::Null));
        }
        for n in [2,4,5,7] {
            let Err(e) = r.call("getObject", &[Arg::Number(n as f64)], &query) else { panic!("conversion should fail"); };
            assert_eq!(error_parts(&e),Some((668,"Ошибка выполнения SQL 22018 \nНевозможное преобразование: Object")));
        }
        assert!(matches!(r.call("getDate", &[Arg::Number(5.0)], &query).unwrap(),ResultValue::Date(200.0)));
        assert!(matches!(r.call("_getDate", &[Arg::Number(5.0)], &query).unwrap(),ResultValue::DateArray(v) if v==[100.0,200.0]));
        let Err(e) = r.call("getObject", &[Arg::String("missing".into())], &query) else { panic!("unknown field"); };
        assert_eq!(error_parts(&e),Some((668,"Ошибка выполнения SQL 42S22 \nНесуществующее поле: missing")));
        r.call("next", &[], &query).unwrap();
        assert!(matches!(r.call("getObject", &[Arg::Number(3.0)], &query).unwrap(),ResultValue::Null));
    }
}
impl Handle {
    fn connection(&self) -> Option<Arc<SnapshotCell<Connection>>> {
        match self {
            Self::Manager => None,
            Self::Connection(c) => Some(c.clone()),
            Self::Statement(s) => Some(s.borrow().connection),
            Self::Rows(r) => Some(r.borrow().connection),
        }
    }
    pub(crate) fn scope_handle(&self) -> Option<super::database::ScopeHandle> {
        self.connection().and_then(|c| c.borrow().shared_scope)
    }
    pub(crate) fn bind_scope(&self, host: &dyn super::database::DatabaseHost) {
        if let Some(c) = self.connection() {
            let scope = c.borrow().scope;
            if scope != 0 && c.borrow().shared_scope.is_none() {
                c.borrow_mut().shared_scope = host.export_scope(scope);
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
        match self {Self::Statement(s)=>s.borrow().bound_list.clone(),_=>None}
    }
    pub(crate) fn list_snapshot(&self) -> Result<(u32,u16,Vec<u32>),String> {
        let Self::Rows(r)=self else{return Err("Expected SQL result list".into());};
        let r=r.borrow();if r.closed||r.connection.borrow().closed{return Err("SQL result closed".into());}
        let scope = r.connection.borrow().scope;
        Ok((scope,r.area.unwrap_or(0),r.oids.as_ref().clone()))
    }
    pub(crate) fn database_scope(&self) -> Option<u32> {
        match self {
            Self::Manager => None,
            Self::Connection(c) => Some(c.borrow().scope),
            Self::Statement(s) => Some(s.borrow().connection.borrow().scope),
            Self::Rows(r) => Some(r.borrow().connection.borrow().scope),
        }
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
    page: Option<(usize, usize)>, // global start and native estimated row count
    closed: bool,
    mount_revision: Option<u64>,
}
impl Connection {
    fn mount_revision(&self) -> Option<u64> {
        self.shared_scope.as_ref().and_then(|s| s.lock().ok().map(|s| s.revision))
    }
}
impl Rows {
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
pub enum Arg {
    List(BoundList),
    Null,
    Database(u32),
    String(String),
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
    Date(f64),
    DateArray(Vec<f64>),
    Decimal([u8; 34]),
    DecimalArray(Vec<[u8; 34]>),
    Handle(Handle),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Column {
    Object,
    FreeTextRank,
    Annotation,
    Oid,
    Field(String),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Projection(pub Vec<Column>);
impl Projection {
    pub fn has_fields(&self) -> bool {
        self.0.iter().any(|c| matches!(c, Column::Field(_)))
    }
    fn index(&self, args: &[Arg]) -> Result<Option<usize>, String> {
        match args {
            [Arg::String(name)] => self
                .0
                .iter()
                .position(|c| match c {
                    Column::Object => name == "OBJECT",
                    Column::FreeTextRank => name == "FREETEXT_RANK",
                    Column::Annotation => name == "ANNOTATION(OBJECT)",
                    Column::Oid => name == "OID",
                    Column::Field(n) => name == n,
                })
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
    Dates(Vec<f64>),
    Decimals(Vec<[u8; 34]>),
    StreamRef { oid: u32, field: u16, kind: u16, present: bool },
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
    pub(super) fn object_page(
        scope: u32,
        page: super::database::ObjectPage,
        sql: &str,
    ) -> Result<Self, String> {
        let result = Self::identities(scope, page.area, page.ids, sql)?;
        if let Self::Rows(rows) = &result {
            rows.borrow_mut().page = Some((page.start, page.estimated));
        }
        Ok(result)
    }
    pub(super) fn identities(
        scope: u32,
        area: u16,
        oids: Vec<u32>,
        sql: &str,
    ) -> Result<Self, String> {
        Ok(Self::Rows(Arc::new(SnapshotCell::new(Rows {
            area: Some(area),
            connection: Arc::new(SnapshotCell::new(Connection {
                closed: false,
                scope,
                shared_scope: None,
            })),
            oids: Arc::new(oids),
            projection: script_query(sql)?.projection,
            cells: Arc::new(Vec::new()),
            row_cache: None,
            cursor_fields: None,
            cursor_window: None,
            fulltext: Default::default(),
            position: -1,
            page: None,
            closed: false,
            mount_revision: None,
        }))))
    }
    fn prepare_row(
        r: &mut Rows,
        method: &str,
        host: &dyn super::database::DatabaseHost,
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
            || r.connection.borrow().closed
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
        let scope = r.connection.borrow().scope;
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
                    Column::Field(name) => area
                        .fields
                        .values()
                        .find(|f| f.name == *name)
                        .map(|f| Some((f.id, f.kind)))
                        .ok_or_else(|| format!("Unknown SQL field {name}")),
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
    pub fn call(
        &self,
        method: &str,
        args: &[Arg],
        query: &dyn Fn(u32, &str) -> Result<QueryData, String>,
    ) -> Result<ResultValue, String> {
        self.call_with_database(method, args, query, None)
    }
    pub(crate) fn call_with_database(
        &self,
        method: &str,
        args: &[Arg],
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
                        script_query(sql)?;
                        return Ok(V::Handle(Self::Statement(Arc::new(SnapshotCell::new(
                            Statement {
                                connection: c.clone(),
                                sql: sql.clone(),
                                closed: false,
                                result: None,
                                bound_list,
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
                        let QueryData {
                            area,
                            oids,
                            cells,
                            fulltext,
                        } = query(s.connection.borrow().scope, &s.sql)?;
                        // Identity-only cursors do not materialize cell arrays.
                        // Area P paginates these even for millions of objects.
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
                            projection: script_query(&s.sql)?.projection,
                            position: -1,
                            page: None,
                            closed: false,
                        }));
                        s.result = Some(r.clone());
                        Ok(if method == "execute" {
                            V::Bool(!r.borrow().oids.is_empty())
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
                let mut r = r.borrow_mut();
                // Native JDBC cursors retain their position, but do not keep
                // a detached Volume alive. Materialized cells must not bypass
                // that lifetime check after the mount table has changed.
                if let Some(database) = database {
                    let c = r.connection.borrow();
                    if c.mount_revision() != r.mount_revision {
                        let position = match method {
                            "next" if args.is_empty() => r.position + 1,
                            "prev" if args.is_empty() => r.position - 1,
                            "absolute" => match args {
                                [Arg::Number(n)] if n.is_finite() && n.fract()==0.0 && n.abs()<=i32::MAX as f64 =>
                                    *n as i64 - r.page.map_or(0, |(start,_)| start as i64),
                                _ => -1,
                            },
                            "getString"|"_getString"|"getDate"|"_getDate"|"getTimestamp"|
                            "getLongDouble"|"_getLongDouble"|"getInt"|"_getInt"|"getObject"|
                            "getAsciiStream"|"getStream"|"_getStream" => r.position,
                            _ => -1,
                        };
                        if position >= 0 {
                            if let Some(oid) = r.oids.get(position as usize) {
                                if database.read(c.scope, *oid)?.is_none() { return Err(api_error(603, "")); }
                            }
                        }
                    }
                }
                if let Some(database) = database { Self::prepare_row(&mut r, method, database)?; }
                if method == "close" && args.is_empty() {
                    // Native JDBCResult.close returns False and keeps this
                    // cursor usable. Rust releases its data with the last Rc.
                    return Ok(V::Bool(false));
                }
                if r.closed || r.connection.borrow().closed {
                    return Err("SQL result/connection closed".into());
                }
                match method {
                    // JDBCResult::beforeFirst (007bfe60 -> 007cfff0).
                    // Rewind this result; do not rerun the query or close it.
                    "beforeFirst" if args.is_empty() => {
                        r.position = -1;
                        Ok(V::Null)
                    }
                    "afterLast" if args.is_empty() => {
                        r.position = r.oids.len() as i64;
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
                            *n as i64 - r.page.map_or(0, |(start, _)| start as i64)
                        } else {
                            return Err("invalid cursor arguments".into());
                        };
                        r.position = p;
                        Ok(V::Bool(p >= 0 && (p as usize) < r.oids.len()))
                    }
                    "getAsciiStream" | "getStream" | "_getStream" => {
                        let Some(col) = r.projection.index(args)? else {
                            return Ok(V::Null);
                        };
                        if r.position < 0 || r.position as usize >= r.oids.len() {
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
                        Ok(r.oids
                            .get(r.position as usize)
                            .map(|oid| {
                                let oid = match r.cell(col) {
                                    Some(ColumnValues::IdentityOid(id)) => *id,
                                    _ => *oid,
                                };
                                V::Annotation(oid, r.connection.borrow().scope)
                            })
                            .unwrap_or(V::Null))
                    }
                    "getDate" | "_getDate" | "getTimestamp" | "getLongDouble"
                    | "_getLongDouble" => {
                        let Some(col) = r.projection.index(args)? else {
                            return Ok(V::Null);
                        };
                        if r.position < 0 || r.position as usize >= r.oids.len() {
                            return Ok(V::Null);
                        }
                        let cell = r.cell(col).ok_or("SQL typed column missing")?;
                        Ok(match cell {
                            ColumnValues::Dates(values)
                                if method.contains("Date") || method == "getTimestamp" =>
                            {
                                if values.is_empty() {
                                    V::Null
                                } else if method.starts_with('_') {
                                    V::DateArray(values.clone())
                                } else {
                                    V::Date(if method == "getDate" { *values.last().unwrap() } else { values[0] })
                                }
                            }
                            ColumnValues::Decimals(values) if method.contains("LongDouble") => {
                                if values.is_empty() {
                                    V::Null
                                } else if method.starts_with('_') {
                                    V::DecimalArray(values.clone())
                                } else {
                                    V::Decimal(values[0])
                                }
                            }
                            _ => return Err(format!("SQL {method} column type mismatch")),
                        })
                    }
                    "getString" | "_getString" => {
                        // Native 007bebb0: names or one-based integer ordinals.
                        // 007cff40 throws on an unknown name; 007d2310 returns
                        // null for an invalid ordinal or a cursor outside a row.
                        let col = r.projection.index(args)?;
                        let Some(col) = col else {
                            return Ok(V::Null);
                        };
                        if !matches!(r.projection.0[col], Column::Field(_)) {
                            return Err("getString requires a string field column".into());
                        }
                        if r.position < 0 || r.position as usize >= r.oids.len() {
                            return Ok(V::Null);
                        }
                        let cell = r.cell(col).ok_or("SQL result column data missing")?;
                        let converted;
                        let values = match cell {
                            ColumnValues::Strings(v) => v,
                            ColumnValues::Links(v) => {
                                converted = v.iter().map(u32::to_string).collect::<Vec<_>>();
                                &converted
                            }
                            ColumnValues::Dates(v) => {
                                converted = v
                                    .iter()
                                    .map(|&millis| {
                                        let p = super::date::Date { millis }.parts();
                                        format!("{:02}.{:02}.{:04}", p[2], p[1] + 1, p[0])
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
                            // Native scalar strings expose the final stored
                            // occurrence; _getString preserves all occurrences.
                            // Verified against a two-address letter in post.db4.
                            let value = if matches!(cell, ColumnValues::Strings(_)) {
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
                        let Some(&oid) = r.oids.get(r.position as usize) else {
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
                        if !matches!(r.projection.0[col], Column::Field(_)) {
                            return Err(conversion());
                        }
                        Ok(match r.cell(col).ok_or("SQL result column data missing")? {
                            ColumnValues::Strings(v) if v.len() <= 1 =>
                                v.first().cloned().map(V::String).unwrap_or(V::Null),
                            ColumnValues::Dates(v) if v.len() <= 1 =>
                                v.first().copied().map(V::Date).unwrap_or(V::Null),
                            ColumnValues::Links(v) if v.is_empty() => V::Null,
                            ColumnValues::Decimals(v) if v.is_empty() => V::Null,
                            ColumnValues::StreamRef { present: false, .. } => V::Null,
                            _ => return Err(conversion()),
                        })
                    }
                    "getInt" | "_getInt" => {
                        let Some(col) = r.projection.index(args)? else {
                            return Err(format!(
                                "projection has column 1..{} only",
                                r.projection.0.len()
                            ));
                        };
                        if matches!(method, "getInt" | "_getInt")
                            && r.projection.0[col] == Column::Object
                        {
                            return Err(format!("{method} requires an OID projection"));
                        }
                        // Native 007d2a30 returns no array outside a row.
                        if method == "_getInt"
                            && (r.position < 0 || r.position as usize >= r.oids.len())
                        {
                            return Ok(V::Null);
                        }
                        if r.position < 0 {
                            return Err("cursor before first row".into());
                        }
                        let mut oid = *r
                            .oids
                            .get(r.position as usize)
                            .ok_or("cursor not on a row")?;
                        if let Some(ColumnValues::IdentityOid(joined)) = r.cell(col) {
                            oid = *joined;
                        }
                        if matches!(r.projection.0[col], Column::Field(_)) {
                            let cell = r.cell(col).ok_or("SQL result column data missing")?;
                            let values = match cell {
                                ColumnValues::Links(values) => values.clone(),
                                ColumnValues::Strings(values) => values
                                    .iter()
                                    .map(|s| {
                                        s.trim().parse::<i32>().map(|n| n as u32).map_err(|_| {
                                            "SQL integer conversion failed".to_string()
                                        })
                                    })
                                    .collect::<Result<Vec<_>, _>>()?,
                                _ => {
                                    return Err(format!(
                                        "{method} requires an OID or convertible field"
                                    ))
                                }
                            };
                            return Ok(if method == "_getInt" {
                                if values.is_empty() {
                                    V::Null
                                } else {
                                    V::IntArray(values.iter().map(|n| *n as i32).collect())
                                }
                            } else {
                                // Scalar access uses the final stored occurrence,
                                // like getString. _getInt preserves every value in
                                // storage order. Native bankruptcy reports rely on
                                // this when an act has several "Основание" links.
                                values
                                    .last()
                                    .map(|n| V::Number(*n as f64))
                                    .unwrap_or(V::Null)
                            });
                        }
                        if method == "_getInt" {
                            // Native 007bfc60 / 007bcff9: array of signed ints.
                            // SELECT OID has one value per row. General field
                            // projections/multivalued SQL are not implemented.
                            return Ok(V::IntArray(vec![oid as i32]));
                        }
                        Ok(match &r.projection.0[col] {
                            Column::Object => V::Object(oid, r.connection.borrow().scope),
                            Column::Oid => V::Number(oid as f64),
                            Column::FreeTextRank => {
                                V::Number(r.fulltext.ranks.get(&oid).copied().unwrap_or(0) as f64)
                            }
                            Column::Field(_) | Column::Annotation => {
                                return Err(
                                    "getObject for field projections is not implemented".into()
                                )
                            }
                        })
                    }
                    "_getEstimatedSize" if args.is_empty() => Ok(V::Number(
                        r.page.map_or(r.oids.len(), |(_, total)| total) as f64,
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
