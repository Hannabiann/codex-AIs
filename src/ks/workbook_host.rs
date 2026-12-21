//! Local KS file jobs. Interpret the supplied source with isolated arguments,
//! never a command shell or the server's catalog, session or database.
use super::*;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
const SHEET: &str = "\0xl.sheet";
const CELL: &str = "\0xl.cell";
const POSITION: &str = "\0xl.position";

#[derive(Default)]
pub(super) struct TempFiles {
    created: HashMap<String, PathBuf>,
    pending: HashSet<PathBuf>,
}

impl TempFiles {
    pub fn track(&mut self, name: &str, path: &Path) {
        self.created.insert(name.into(), path.to_owned());
    }
    pub fn forget(&mut self, path: &Path) {
        self.created.retain(|_, p| p != path);
        self.pending.remove(path);
    }
    pub fn clear(&mut self) {
        // Normal scripts remove their own files. If cancellation bypassed
        // finally, clean only the inputs explicitly handed to this command.
        for path in self.pending.drain() {
            if self.created.values().any(|p| p == &path)
                && path.canonicalize().as_ref().ok() == Some(&path)
            {
                let _ = std::fs::remove_file(path);
            }
        }
        self.created.clear();
    }
    // Legacy commands may not quote paths with spaces. Accept only full
    // names already issued in this request, without expanding shell syntax.
    fn operands(&self, mut cmd: &str) -> Result<Vec<(String, PathBuf)>, Fault> {
        let mut result = Vec::new();
        while !cmd.trim_start().is_empty() {
            cmd = cmd.trim_start();
            if result.len() == 4 {
                return Err("Unexpected kdb argument".into());
            }
            let quoted = cmd.starts_with('"');
            if quoted {
                cmd = &cmd[1..];
            }
            let (name, path) = self
                .created
                .iter()
                .filter(|(name, _)| {
                    let Some(mut rest) = cmd.strip_prefix(&**name) else {
                        return false;
                    };
                    if quoted {
                        let Some(r) = rest.strip_prefix('"') else {
                            return false;
                        };
                        rest = r;
                    }
                    rest.is_empty() || rest.starts_with(char::is_whitespace)
                })
                .max_by_key(|(name, _)| name.len())
                .ok_or("kdb requires this request's temporary files")?;
            let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
            if !meta.is_file()
                || meta.file_type().is_symlink()
                || path.canonicalize().ok().as_ref() != Some(path)
                || result.iter().any(|(_, p)| p == path)
            {
                return Err("kdb file must be a distinct local temporary file".into());
            }
            result.push((name.clone(), path.clone()));
            cmd = &cmd[name.len() + usize::from(quoted)..];
        }
        Ok(result)
    }
}
fn input(path: &Path, limit: u64) -> Result<Vec<u8>, Fault> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("kdb input limit".into());
    }
    Ok(bytes)
}
impl Runtime<'_> {
    pub(super) fn run_local_command(&self, values: &[Value]) -> Option<Result<Value, Fault>> {
        let command = values.first()?.text();
        let (exe, line) = command.trim().split_once(char::is_whitespace)?;
        if !exe
            .trim_matches('"')
            .replace('\\', "/")
            .eq_ignore_ascii_case("kdb/kdb.exe")
        {
            return None;
        }
        Some((|| {
            if self.office.is_some()
                || self.authenticating
                || !matches!(
                    values,
                    [
                        _,
                        Value::Null,
                        Value::ReadStream(_),
                        Value::ReadStream(_),
                        Value::ReadStream(_),
                        Value::Bool(true)
                    ]
                )
            {
                return Err("kdb expects a synchronous local file job".into());
            }
            let files = self.temp_commands.borrow().operands(line)?;
            let [(script, src), (name, book), (xml_name, xml), (dest, out)] = files.as_slice()
            else {
                return Err("kdb expects script, workbook, data and destination".into());
            };
            if !files.iter().all(|(_, p)| self.is_script_temp_file(p)) {
                return Err("kdb outside KS temporary directory".into());
            }
            if std::fs::metadata(out).map_err(|e| e.to_string())?.len() != 0 {
                return Err("kdb requires a fresh output".into());
            }
            self.temp_commands
                .borrow_mut()
                .pending
                .extend(files.iter().map(|(_, p)| p.clone()));
            let source = input(src, 128 * 1024)?;
            let text = match source.strip_prefix(&[239, 187, 191]) {
                Some(s) => std::str::from_utf8(s)
                    .map_err(|e| e.to_string())?
                    .to_owned(),
                None => crate::db::decode(&source),
            };
            let program = parser::parse(&text).map_err(|e| e.to_string())?;
            validate(&program)?;
            let mut vm = Runtime::new("");
            vm.instruction_limit = Some(24_000_000);
            vm.scopes[0].borrow_mut().insert(
                "args".into(),
                array(
                    [exe, script, name, xml_name, dest]
                        .into_iter()
                        .map(|s| Value::String(s.into())),
                ),
            );
            vm.office = Some(Box::new(Office {
                input_name: name.clone(),
                input: Some(input(book, 64 * 1024 * 1024)?),
                xml_name: xml_name.clone(),
                xml: input(xml, 64 * 1024 * 1024)?,
                destination: dest.clone(),
                ..Office::default()
            }));
            match vm.list(&program) {
                Ok(Flow::Next | Flow::Return(_)) | Err(Fault::Return(..)) => (),
                Err(err) => return Err(format!("kdb: {err}").into()),
                _ => return Err("kdb: invalid script control flow".into()),
            }
            let bytes = vm
                .office
                .take()
                .and_then(|mut host| host.output.take())
                .ok_or("kdb: script did not save the workbook")?;
            crate::execution::check()?;
            // Only the parent KS job can copy the finished file to the caller.
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .open(out)
                .map_err(|e| e.to_string())?;
            std::io::Write::write_all(&mut file, &bytes).map_err(|e| e.to_string())?;
            Ok(Value::integer(0))
        })())
    }
}

// The child can use local variables, flow control and data-only objects.
// Restrict calls before interpreting any statement. No eval, shell, dynamic
// calls, files, network or user functions in the isolated runtime.
fn validate(program: &[Stmt]) -> Result<(), Fault> {
    fn expr(e: &Expr, names: &HashSet<String>) -> bool {
        let is_expr = |e: &Expr| expr(e, names);
        match e {
            Expr::Name(n) => {
                names.contains(n)
                    || matches!(n.as_str(), "args" | "null" | "false" | "true" | "undefined")
            }
            Expr::Number(_) | Expr::String(_) | Expr::Regex(_, _) => true,
            Expr::Unary(op, arg) if op == "new" => {
                let Expr::Call(ctor, args) = arg.as_ref() else {
                    return false;
                };
                let Expr::Name(n) = ctor.as_ref() else {
                    return false;
                };
                match n.as_str() {
                    "Array" => args.is_empty(),
                    "OLEobject" | "SynchronousOLEobject" => {
                        matches!(args.as_slice(),[Expr::String(id)]
                        if matches!(id.to_ascii_lowercase().as_str(),
                            "excel.application"|"msxml2.domdocument"|"msxml2.domdocument.3.0"|"msxml2.domdocument.4.0"|"msxml2.domdocument.6.0"))
                    }
                    _ => false,
                }
            }
            Expr::Unary(op, arg) if matches!(op.as_str(), "++" | "--" | "post++" | "post--") => {
                matches!(arg.as_ref(), Expr::Name(n) if names.contains(n))
            }
            Expr::Unary(op, arg) => {
                matches!(op.as_str(), "!" | "-" | "+" | "typeof" | "~") && is_expr(arg)
            }
            Expr::Conditional(c, t, f) => is_expr(c) && is_expr(t) && is_expr(f),
            Expr::Binary(op, a, b) if op == "=" => {
                is_expr(b)
                    && match a.as_ref() {
                        Expr::Name(n) => names.contains(n),
                        Expr::Member(owner, key) => {
                            is_expr(owner)
                                && matches!(key.as_ref(), Expr::String(s)
                        if s.eq_ignore_ascii_case("DisplayAlerts") || s.eq_ignore_ascii_case("Value"))
                        }
                        _ => false,
                    }
            }
            Expr::Binary(op, a, b) => {
                matches!(
                    op.as_str(),
                    "+" | "-"
                        | "*"
                        | "/"
                        | "%"
                        | "&&"
                        | "||"
                        | "<"
                        | ">"
                        | "<="
                        | ">="
                        | "=="
                        | "!="
                        | "==="
                        | "!=="
                ) && is_expr(a)
                    && is_expr(b)
            }
            Expr::Member(a, b) => is_expr(a) && is_expr(b),
            Expr::Call(f, args) => {
                let Expr::Member(o, k) = f.as_ref() else {
                    return false;
                };
                let Expr::String(method) = k.as_ref() else {
                    return false;
                };
                matches!(
                    method.to_ascii_lowercase().as_str(),
                    "exec"
                        | "push"
                        | "open"
                        | "saveas"
                        | "close"
                        | "quit"
                        | "item"
                        | "find"
                        | "findnext"
                        | "load"
                        | "selectsinglenode"
                ) && is_expr(o)
                    && args.iter().all(is_expr)
            }
            _ => false,
        }
    }
    fn statement(s: &Stmt, names: &mut HashSet<String>) -> bool {
        match s.unlocated() {
            Stmt::Empty | Stmt::Break | Stmt::Continue => true,
            Stmt::Block(v) => v.iter().all(|s| statement(s, names)),
            Stmt::Var(vars) => vars.iter().all(|(name, val)| {
                if matches!(
                    name.as_str(),
                    "this" | "args" | "Shell" | "OLEobject" | "SynchronousOLEobject" | "Array"
                ) {
                    return false;
                }
                // A self-reference in a new declaration may otherwise resolve
                // to the parent runtime's built-in object of the same name.
                let valid = val.as_ref().is_none_or(|e| expr(e, names));
                names.insert(name.clone());
                valid
            }),
            Stmt::Expression(e) | Stmt::Throw(e) => expr(e, names),
            Stmt::Return(e) => e.as_ref().is_none_or(|e| expr(e, names)),
            Stmt::If(e, yes, no) => {
                expr(e, names)
                    && statement(yes, names)
                    && no.as_ref().is_none_or(|s| statement(s, names))
            }
            Stmt::For(init, condition, update, body) => {
                init.as_ref().is_none_or(|s| statement(s, names))
                    && condition.as_ref().is_none_or(|e| expr(e, names))
                    && update.as_ref().is_none_or(|e| expr(e, names))
                    && statement(body, names)
            }
            Stmt::While(e, b) | Stmt::Do(b, e) => expr(e, names) && statement(b, names),
            Stmt::Try(body, None, Some(end)) => statement(body, names) && statement(end, names),
            _ => false,
        }
    }
    let mut names = HashSet::new();
    if !program.iter().all(|s| statement(s, &mut names)) {
        return Err("kdb: unsupported operation in isolated KS script".into());
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Office {
    input_name: String,
    input: Option<Vec<u8>>,
    xml_name: String,
    xml: Vec<u8>,
    destination: String,
    output: Option<Vec<u8>>,
    book: Option<xls_report::Workbook>,
    save: bool,
    search: Option<Search>,
}
struct Search {
    sheet: usize,
    query: String,
    positions: BTreeSet<usize>,
}
fn object<const N: usize>(properties: [(&str, Value); N]) -> Value {
    Value::Object(Rc::new(RefCell::new(
        properties
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    )))
}
fn index(o: &Object, k: &str) -> Option<usize> {
    if let Some(Value::Number(Number::Integer(n))) = o.borrow().get(k) {
        (*n).try_into().ok()
    } else {
        None
    }
}
fn method(name: &str) -> Value {
    Value::Native(format!("workbook.{name}"))
}
pub(super) fn application() -> Value {
    object([
        ("Workbooks", object([("Open", method("open"))])),
        ("Quit", method("quit")),
    ])
}
fn address(cell: &xls_report::Cell) -> String {
    let mut name = String::new();
    let mut n = usize::from(cell.column) + 1;
    while n > 0 {
        n -= 1;
        name.insert(0, (b'A' + (n % 26) as u8) as char);
        n /= 26;
    }
    format!("${name}${}", usize::from(cell.row) + 1)
}
impl Office {
    pub fn xml_input(&self, name: &str) -> Result<&[u8], Fault> {
        if name != self.xml_name {
            return Err("kdb: XML input outside local arguments".into());
        }
        Ok(&self.xml)
    }
    fn workbook(&self) -> Result<&xls_report::Workbook, Fault> {
        self.book.as_ref().ok_or_else(|| "No workbook open".into())
    }
    pub fn set_value(&mut self, target: &Object, val: &Value) -> Result<(), Fault> {
        if let Some(i) = index(target, CELL) {
            let text = val.text();
            self.book
                .as_mut()
                .ok_or("Workbook closed")?
                .set(i, text.clone())?;
            if let Some(search) = &mut self.search {
                if Some(search.sheet) == index(target, SHEET) {
                    let p = index(target, POSITION).ok_or("Invalid cell position")?;
                    if text.to_lowercase().contains(&search.query) {
                        search.positions.insert(p);
                    } else {
                        search.positions.remove(&p);
                    }
                }
            }
        }
        Ok(())
    }
    fn found(&self, p: Option<usize>) -> Result<Value, Fault> {
        let Some(p) = p else { return Ok(Value::Null) };
        let sheet = self.search.as_ref().ok_or("No active Find")?.sheet;
        let book = self.workbook()?;
        let cell = book.sheet(sheet)?.get(p).ok_or("Cell outside sheet")?;
        Ok(object([
            (CELL, Value::integer(cell.record as i64)),
            (SHEET, Value::integer(sheet as i64)),
            (POSITION, Value::integer(p as i64)),
            ("Value", Value::String(book.text(cell.record)?.into())),
            ("Address", Value::String(address(cell).into())),
        ]))
    }
    pub fn call(
        &mut self,
        name: &str,
        owner: Option<&Value>,
        args: &[Value],
    ) -> Result<Value, Fault> {
        let sheet = || match owner {
            Some(Value::Object(o)) => index(o, SHEET).ok_or("No worksheet selected"),
            _ => Err("Worksheet required"),
        };
        match (name, args) {
            ("open", [path]) if path.text() == self.input_name => {
                let data = self.input.take().ok_or("Workbook already opened")?;
                let book = xls_report::Workbook::open(&data)?;
                let sheets = object([
                    ("Count", Value::integer(book.len() as i64)),
                    ("Item", method("item")),
                ]);
                self.book = Some(book);
                Ok(object([
                    ("Application", application()),
                    ("SaveAs", method("saveas")),
                    ("Sheets", sheets.clone()),
                    ("Worksheets", sheets),
                    ("Close", method("close")),
                ]))
            }
            ("saveas", [path]) if path.text() == self.destination => {
                self.workbook()?;
                self.save = true;
                Ok(Value::Null)
            }
            ("item", [Value::Number(Number::Integer(n))]) if *n > 0 => {
                let s = usize::try_from(*n - 1).map_err(|e| e.to_string())?;
                self.workbook()?.sheet(s)?;
                let range = object([
                    (SHEET, Value::integer(s as i64)),
                    ("Find", method("find")),
                    ("FindNext", method("next")),
                ]);
                Ok(object([("UsedRange", range)]))
            }
            ("find", [query]) => {
                let sheet = sheet()?;
                let book = self.workbook()?;
                let query = query.text().to_lowercase();
                let mut positions = BTreeSet::new();
                for (p, cell) in book.sheet(sheet)?.iter().enumerate() {
                    if book.text(cell.record)?.to_lowercase().contains(&query) {
                        positions.insert(p);
                    }
                }
                let first = positions.first().copied();
                self.search = Some(Search {
                    sheet,
                    query,
                    positions,
                });
                self.found(first)
            }
            ("next", [Value::Object(last)]) => {
                let search = self.search.as_ref().ok_or("FindNext requires Find")?;
                if sheet()? != search.sheet || index(last, SHEET) != Some(search.sheet) {
                    return Err("FindNext worksheet mismatch".into());
                }
                let pos = index(last, POSITION).ok_or("FindNext expects a range")?;
                self.found(
                    search
                        .positions
                        .range(pos + 1..)
                        .next()
                        .or_else(|| search.positions.first())
                        .copied(),
                )
            }
            ("close", [Value::Bool(true)] | []) if self.save => {
                self.output = Some(self.book.take().ok_or("No open workbook")?.save()?);
                Ok(Value::Null)
            }
            ("quit", []) => Ok(Value::Null),
            _ => Err(format!("Unsupported workbook operation {name}").into()),
        }
    }
}

// The file engine supports captures on the expression object itself. Copies
// of the handle see the latest successful execution in this child runtime.
#[derive(Debug)]
pub(super) struct Expression {
    pub inner: regex::Regex,
    groups: RefCell<Vec<Option<String>>>,
}
impl Expression {
    pub fn new(inner: regex::Regex) -> Self {
        Self {
            inner,
            groups: Default::default(),
        }
    }
    pub fn member(&self, key: &str) -> Result<Value, Fault> {
        match key {
            "exec" => Ok(method("regexp")),
            "source" => Ok(Value::String(self.inner.as_str().into())),
            _ => Ok(key
                .strip_prefix('$')
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|n| self.groups.borrow().get(n).cloned().flatten())
                .map(|s| Value::String(s.into()))
                .unwrap_or(Value::Null)),
        }
    }
    pub fn exec(&self, args: &[Value]) -> Result<Value, Fault> {
        let text = args.first().ok_or("RegExp.exec requires a string")?.text();
        let mut groups = self.groups.borrow_mut();
        groups.clear();
        let Some(found) = self.inner.captures(&text) else {
            return Ok(Value::Null);
        };
        groups.extend(found.iter().map(|m| m.map(|m| m.as_str().to_owned())));
        let result = array(groups.iter().map(|s| {
            s.as_deref()
                .map(|x| Value::String(x.into()))
                .unwrap_or(Value::Null)
        }));
        if let Value::Array(o) = &result {
            o.borrow_mut()
                .insert("input".into(), Value::String(text.clone().into()));
            o.borrow_mut().insert(
                "index".into(),
                Value::integer(
                    text[..found.get(0).map_or(0, |m| m.start())]
                        .chars()
                        .count() as i64,
                ),
            );
        }
        Ok(result)
    }
}
