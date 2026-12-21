//! Plan a read-only reverse join from the *executing* KS program.  The proof
//! follows branches on actual scalar parameters. Other inputs are opaque. A
//! descriptor can only be tested for type/reference, and a row can only supply
//! an identity. Each loop must close on its own cursor and may not carry any
//! mutable state other than the checked, initially empty destination array.
//!
//! This is deliberately conservative. Unsupported instructions, modified SQL,
//! other methods, shared destinations, unproved back edges or writes leave the
//! caller's operand stack untouched and execute the original program.
use super::*;
use crate::ks::compiled::Program;
use compiled_runtime::Cell;
use std::collections::HashSet;

#[derive(Clone)]
enum Data {
    Scalar(Value),
    Func(Rc<Function>),
    ThisCall,
    Root,
    AreaId,
    Oid,
    Seen,
    Struct,
    AreaKey,
    Area,
    FieldKey,
    Field,
    Kind,
    Ref,
    Child,
    ChildId,
    // Literal SQL can never stand in for an identifier or a bound value.
    Text(Vec<Part>),
    Result,
    Driver,
    Connection,
    Statement,
    EmptyArray,
    Found,
    Unknown,
}
#[derive(Clone, PartialEq)]
enum Part {
    Literal(String),
    Area,
    Field,
    Id,
}
impl Data {
    fn null() -> Self {
        Self::Scalar(Value::Null)
    }
    fn boolean(x: bool) -> Self {
        Self::Scalar(Value::Bool(x))
    }
    fn scalar(v: &Value) -> Option<Self> {
        matches!(
            v,
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)
        )
        .then(|| Self::Scalar(v.clone()))
    }
    fn as_text(self) -> Option<Vec<Part>> {
        match self {
            Self::Text(parts) => Some(parts),
            Self::Scalar(Value::String(s)) => {
                let text = s.borrow();
                (text.as_str().len() <= 160).then(|| vec![Part::Literal(text.as_str().to_owned())])
            }
            Self::Oid => Some(vec![Part::Id]),
            _ => None,
        }
    }
    fn join(self, other: Self) -> Option<Self> {
        let mut pieces = self.as_text()?;
        pieces.extend(other.as_text()?);
        (pieces.len() <= 18).then_some(Self::Text(pieces))
    }
    fn is_reverse_sql(&self) -> bool {
        let Self::Text(parts) = self else {
            return false;
        };
        let mut query = String::new();
        for p in parts {
            match p {
                Part::Literal(s)
                    if s.len() <= 160 && s.is_ascii() && !s.contains(['@', '#', '!']) =>
                {
                    query.push_str(s)
                }
                Part::Area => query.push('@'),
                Part::Field => query.push('#'),
                Part::Id => query.push('!'),
                _ => return false,
            }
        }
        let normal = query.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        normal
            .replace(" =", "=")
            .replace("= ", "=")
            .eq_ignore_ascii_case("SELECT OBJECT FROM \"@\" WHERE \"#\"=!")
    }
    fn same_arg(&self, arg: &Self) -> bool {
        match (self, arg) {
            (Self::Child, Self::Root) | (Self::Seen, Self::Seen) => true,
            (Self::Scalar(a), Self::Scalar(b)) => equal(a, b),
            _ => false,
        }
    }
}

#[derive(Clone)]
enum Slot {
    Name(String),
    Data(Data),
    Method(Data, String),
    Iter(usize, Level),
}
impl Slot {
    fn name(self) -> Option<String> {
        if let Self::Name(s) = self {
            Some(s)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Level {
    Areas,
    Fields,
    Rows,
}
struct Loop {
    level: Level,
    head: usize,
    reads: HashSet<String>,
    changes: HashSet<String>,
}
struct Env<'a> {
    func: &'a Function,
    locals: HashMap<String, Data>,
    loops: Vec<Loop>,
}
impl<'a> Env<'a> {
    fn enter(func: &'a Function, args: &[Data]) -> Option<Self> {
        if func.local_assignments
            || func.activation_args.is_some()
            || func.params.len() > 32
            || args.len() > func.params.len()
        {
            return None;
        }
        let mut locals = HashMap::new();
        if let Some(name) = func.name.clone().or_else(|| {
            func.properties
                .try_borrow()
                .ok()?
                .get("\0name")
                .map(Value::text)
        }) {
            locals.insert(name, Data::ThisCall);
        }
        for (idx, name) in func.params.iter().enumerate() {
            locals.insert(
                name.clone(),
                args.get(idx).cloned().unwrap_or_else(Data::null),
            );
        }
        Some(Self {
            func,
            locals,
            loops: vec![],
        })
    }
    fn set(&mut self, key: String, value: Data, declare: bool) -> Option<()> {
        if key.starts_with('\0') || key == "this" || !declare && !self.locals.contains_key(&key) {
            return None;
        }
        for l in &mut self.loops {
            if l.reads.contains(&key) {
                return None;
            }
            l.changes.insert(key.clone());
        }
        self.locals.insert(key, value);
        Some(())
    }
    fn get(&mut self, rt: &Runtime<'_>, key: &str) -> Option<Data> {
        for l in &mut self.loops {
            if !l.changes.contains(key) {
                l.reads.insert(key.to_owned());
            }
        }
        if let Some(v) = self.locals.get(key) {
            return (!matches!(v, Data::Unknown)).then(|| v.clone());
        }
        if matches!(key, "this" | "arguments") {
            return None;
        }
        let env = &self.func.env;
        if !Rc::ptr_eq(env.first()?, rt.scopes.first()?) {
            return None;
        }
        let mut found = None;
        for scope in env.iter().skip(1).rev() {
            if let Some(v) = scope.try_borrow().ok()?.get(key) {
                if shared_graph::is_shared(scope) {
                    return None;
                }
                found = Some(v.clone());
                break;
            }
        }
        let value = if let Some(v) = found {
            v
        } else {
            if rt
                .scopes
                .iter()
                .skip(1)
                .any(|s| s.borrow().contains_key(key))
            {
                return None;
            }
            rt.get(key).ok()?
        };
        match value {
            Value::Function(f) => Some(Data::Func(f)),
            Value::Host(super::super::host::Handle::Manager) => Some(Data::Driver),
            v @ Value::ReadOnlyObject(_) if key == "Request" => Some(Data::Scalar(v)),
            v => Data::scalar(&v),
        }
    }
    fn read(&mut self, rt: &Runtime<'_>, slot: Slot) -> Option<Data> {
        match slot {
            Slot::Data(x) => Some(x),
            Slot::Name(n) => self.get(rt, &n),
            _ => None,
        }
    }
    fn enter_loop(&mut self, head: usize, level: Level) -> Option<()> {
        if self.loops.len() != level as usize {
            return None;
        }
        self.loops.push(Loop {
            level,
            head,
            reads: HashSet::new(),
            changes: HashSet::new(),
        });
        Some(())
    }
    fn end_loop(&mut self, head: usize, level: Level) -> Option<()> {
        let old = self.loops.pop()?;
        if old.head != head || old.level != level {
            return None;
        }
        // A later read of a loop-local would depend on an arbitrary last row.
        // Do not assume that a previous iteration or any row actually exists.
        for key in old.changes {
            self.locals.insert(key, Data::Unknown);
        }
        Some(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Event {
    Check,
    Append,
    Areas,
    Fields,
    Query,
    Rows,
    Get,
    Probe,
    Push,
    Recurse,
    RowsEnd,
    FieldsEnd,
    AreasEnd,
}
#[derive(Clone, Copy, Default)]
struct Path {
    link: bool,
    target: bool,
    root_seen: bool,
    child_seen: bool,
    empty: bool,
}
struct Trace<'a, 'b> {
    rt: &'a Runtime<'b>,
    params: &'a [Data],
    events: Vec<Event>,
    path: Path,
    prepared: bool,
    executed: bool,
    result: bool,
    budget: usize,
}
impl Trace<'_, '_> {
    fn member(&self, object: Data, key: String) -> Option<Slot> {
        use Data::*;
        let data = match (&object, key.as_str()) {
            (Root, "NumDoc") => Oid,
            (Root, "Area") => AreaId,
            (Child, "NumDoc") => ChildId,
            (Field, "Type") => Kind,
            (Field, "Link") => Ref,
            (Area, "Name") => Text(vec![Part::Area]),
            (Field, "Name") => Text(vec![Part::Field]),
            (Scalar(Value::ReadOnlyObject(r)), "PathObject") => {
                let Value::Object(dir) = r.try_borrow().ok()?.get(&key)?.clone() else {
                    return None;
                };
                Scalar(Value::Object(dir))
            }
            (Scalar(Value::Object(dir)), "Base") => {
                let Value::Database(db) = dir.try_borrow().ok()?.get(&key)?.clone() else {
                    return None;
                };
                if Runtime::db_scope(&db).ok()? != 0 {
                    return None;
                }
                Scalar(Value::Database(db))
            }
            (Scalar(Value::Database(_)), "Struct") => Struct,
            (Seen | Result | Driver | Connection | Statement, _) => {
                return Some(Slot::Method(object, key))
            }
            _ => return None,
        };
        Some(Slot::Data(data))
    }
    fn comparison(&self, a: Data, b: Data) -> Option<bool> {
        use Data::*;
        match (a, b) {
            (Kind, Scalar(Value::Number(Number::Integer(5))))
            | (Scalar(Value::Number(Number::Integer(5))), Kind) => Some(self.path.link),
            (Ref, AreaId) | (AreaId, Ref) if self.path.link => Some(self.path.target),
            (Child | Result | Found, Scalar(Value::Null))
            | (Scalar(Value::Null), Child | Result | Found) => Some(false),
            (Scalar(a), Scalar(b)) => {
                Data::scalar(&a)?;
                Data::scalar(&b)?;
                Some(field_equal(&a, &b))
            }
            _ => None,
        }
    }
    fn call(
        &mut self,
        frame: &mut Env<'_>,
        pc: usize,
        slot: Slot,
        args: Vec<Data>,
        sql: bool,
    ) -> Option<Data> {
        use Data::*;
        if let Slot::Method(obj, name) = slot {
            let a = args.as_slice();
            let event = |this: &mut Self, e: Event, r: Data| {
                this.events.push(e);
                Some(r)
            };
            return match (obj, name.as_str(), a) {
                (Seen, "search", [Oid]) if !sql => event(
                    self,
                    Event::Check,
                    if self.path.root_seen {
                        Found
                    } else {
                        Data::null()
                    },
                ),
                (Seen, "push", [Oid]) if !sql => event(self, Event::Append, EmptyArray),
                (Seen, "search", [ChildId]) if !sql => event(
                    self,
                    Event::Probe,
                    if self.path.child_seen {
                        Found
                    } else {
                        Data::null()
                    },
                ),
                (Seen, "push", [ChildId]) if !sql => event(self, Event::Push, EmptyArray),
                (Driver, "getConnection", [] | [Scalar(Value::Null)]) if sql => Some(Connection),
                (Connection, "prepareStatement", [text])
                    if sql && !self.prepared && text.is_reverse_sql() =>
                {
                    self.prepared = true;
                    Some(Statement)
                }
                (Statement, "execute", []) if sql && self.prepared && !self.executed => {
                    self.executed = true;
                    Some(Data::boolean(true))
                }
                (Statement, "getResultSet", []) if sql && self.executed && !self.result => {
                    self.result = true;
                    Some(Result)
                }
                (Result, "next", []) if !sql => {
                    if frame.loops.len() == 2 {
                        if self.path.empty {
                            return event(self, Event::RowsEnd, Data::boolean(false));
                        }
                        frame.enter_loop(pc, Level::Rows)?;
                        event(self, Event::Rows, Data::boolean(true))
                    } else {
                        frame.end_loop(pc, Level::Rows)?;
                        event(self, Event::RowsEnd, Data::boolean(false))
                    }
                }
                (Result, "getObject", [Scalar(Value::Number(Number::Integer(1)))]) if !sql => {
                    event(self, Event::Get, Child)
                }
                _ => None,
            };
        }
        if sql {
            return None;
        }
        match frame.read(self.rt, slot)? {
            ThisCall
                if args.len() <= self.params.len()
                    && self
                        .params
                        .iter()
                        .enumerate()
                        .all(|(i, v)| args.get(i).unwrap_or(&Data::null()).same_arg(v)) =>
            {
                self.events.push(Event::Recurse);
                Some(Data::null())
            }
            Func(f) if !self.prepared && args.iter().any(Data::is_reverse_sql) => {
                let r = self.run(&f, &args, true)?;
                if !self.result || !matches!(r, Result) {
                    return None;
                }
                self.events.push(Event::Query);
                Some(r)
            }
            _ => None,
        }
    }

    fn run(&mut self, f: &Function, args: &[Data], sql: bool) -> Option<Data> {
        let [Stmt::Compiled(code, start)] = f.body.as_slice() else {
            return None;
        };
        let mut frame = Env::enter(f, args)?;
        let mut stack = Vec::<Slot>::new();
        let mut pc = *start;
        let mut handler = None;
        macro_rules! pop {
            () => {
                frame.read(self.rt, stack.pop()?)?
            };
        }
        loop {
            self.budget = self.budget.checked_sub(1)?;
            if stack.len() > 40 {
                return None;
            }
            let at = pc;
            let i = code.instructions.get(at)?;
            pc += 1;
            let d = match i.op {
                2 => {
                    stack.push(Slot::Name(i.text.clone()));
                    continue;
                }
                3 => Data::Scalar(Value::integer(i.number as i64)),
                0x25 => Data::null(),
                0x26 => Data::boolean(i.number != 0),
                0x34 if i.text.len() <= 192 => Data::Scalar(Value::String(i.text.clone().into())),
                4 => {
                    let b = pop!();
                    pop!().join(b)?
                }
                0x13 | 0x14 => {
                    let b = pop!();
                    let a = pop!();
                    Data::boolean(self.comparison(a, b)? == (i.op == 0x13))
                }
                0x19 | 0x36 => {
                    stack.push(stack.last()?.clone());
                    continue;
                }
                0xb => {
                    stack.pop()?;
                    continue;
                }
                0x24 => continue,
                0x1a | 0x1b | 0x23 => {
                    if i.op != 0x23 {
                        let Data::Scalar(value) = pop!() else {
                            return None;
                        };
                        Data::scalar(&value)?;
                        if value.truth() != (i.op == 0x1b) {
                            continue;
                        }
                    }
                    pc = code
                        .jump((i.end as i64 + i.number as i64).try_into().ok()?)
                        .ok()?;
                    continue;
                }
                0x27 if handler.is_none() && frame.loops.is_empty() && stack.len() == 1 => {
                    return Some(pop!())
                }
                0x2d => {
                    let key = stack.pop()?.name()?;
                    if !frame.locals.contains_key(&key) {
                        frame.set(key, Data::null(), true)?;
                    }
                    continue;
                }
                9 | 0x2c => {
                    let value = pop!();
                    frame.set(stack.pop()?.name()?, value.clone(), i.op == 0x2c)?;
                    value
                }
                0x2f => {
                    let name = stack.pop()?.name()?;
                    let data = pop!();
                    stack.push(self.member(data, name)?);
                    continue;
                }
                0x31 => {
                    let key = pop!();
                    let base = pop!();
                    match (base, key) {
                        (Data::Struct, Data::AreaKey) => Data::Area,
                        (Data::Area, Data::FieldKey) => Data::Field,
                        _ => return None,
                    }
                }
                0x30 if i.number == 0 && !sql => {
                    let name = stack.pop()?.name()?;
                    if name != "Array" || frame.locals.contains_key(&name) {
                        return None;
                    }
                    stack.push(Slot::Data(Data::EmptyArray));
                    Data::null()
                }
                0x35 if !sql => {
                    let (level, key, first, last) = match pop!() {
                        Data::Struct => {
                            (Level::Areas, Data::AreaKey, Event::Areas, Event::AreasEnd)
                        }
                        Data::Area => (
                            Level::Fields,
                            Data::FieldKey,
                            Event::Fields,
                            Event::FieldsEnd,
                        ),
                        _ => return None,
                    };
                    let key_name = stack.pop()?.name()?;
                    match stack.last_mut()? {
                        s @ Slot::Data(Data::Scalar(Value::Number(Number::Integer(0)))) => {
                            frame.enter_loop(at, level)?;
                            frame.set(key_name, key, false)?;
                            self.events.push(first);
                            *s = Slot::Iter(at, level);
                            Data::boolean(true)
                        }
                        Slot::Iter(head, kind) if *head == at && *kind == level => {
                            frame.end_loop(at, level)?;
                            self.events.push(last);
                            Data::boolean(false)
                        }
                        _ => return None,
                    }
                }
                0x2a if (0..=32).contains(&i.number) => {
                    let mut params = Vec::new();
                    for _ in 0..i.number {
                        params.push(pop!());
                    }
                    params.reverse();
                    self.call(&mut frame, at, stack.pop()?, params, sql)?
                }
                // Follow the success edge only. A handler with a finally arm
                // can have effects even when no exception was raised.
                0x3a if sql && handler.is_none() && *i.offsets.get(1)? == 0 => {
                    let catch = code.jump(i.at + 12 + *i.offsets.first()? as usize).ok()?;
                    let end = code.jump(i.at + 20 + *i.offsets.get(2)? as usize).ok()?;
                    if !(pc <= catch && catch < end) {
                        return None;
                    }
                    handler = Some((catch, end, stack.len()));
                    continue;
                }
                0x3b if sql => {
                    let (catch, end, depth) = handler.take()?;
                    if pc != catch || depth != stack.len() {
                        return None;
                    }
                    pc = end;
                    continue;
                }
                _ => return None,
            };
            stack.push(Slot::Data(d));
        }
    }
}

fn shape(rt: &Runtime<'_>, f: &Function, params: &[Data]) -> Option<(bool, bool)> {
    use Event::*;
    if params.len() > f.params.len() || f.params.len() > 32 {
        return None;
    }
    let mut inputs = params.to_vec();
    inputs.resize_with(f.params.len(), Data::null);
    let params = inputs.as_slice();
    let path = |path: Path| {
        let mut trace = Trace {
            rt,
            params,
            path,
            events: vec![],
            prepared: false,
            executed: false,
            result: false,
            budget: 580,
        };
        let Data::Scalar(Value::Null) = trace.run(f, params, false)? else {
            return None;
        };
        Some(trace.events)
    };
    let live = Path {
        link: true,
        target: true,
        ..Path::default()
    };
    let already = Path {
        root_seen: true,
        ..live
    };
    if path(already)? != [Check] {
        return None;
    }
    let plain = [Check, Append, Areas, Fields, FieldsEnd, AreasEnd];
    if path(Path::default())? != plain {
        return None;
    }
    let empty = [
        Check, Append, Areas, Fields, Query, RowsEnd, FieldsEnd, AreasEnd,
    ];
    let direct = [
        Check, Append, Areas, Fields, Query, Rows, Get, Probe, Push, RowsEnd, FieldsEnd, AreasEnd,
    ];
    let duplicate = [
        Check, Append, Areas, Fields, Query, Rows, Get, Probe, RowsEnd, FieldsEnd, AreasEnd,
    ];
    let recursive = [
        Check, Append, Areas, Fields, Query, Rows, Get, Recurse, RowsEnd, FieldsEnd, AreasEnd,
    ];
    let actual = path(live)?;
    let cascade = if actual == direct {
        false
    } else if actual == recursive {
        true
    } else {
        return None;
    };
    let other = Path {
        target: false,
        ..live
    };
    let same = path(other)?;
    let all = if same == plain {
        false
    } else if same == actual {
        true
    } else {
        return None;
    };
    for p in [live, other] {
        if !p.target && !all {
            continue;
        }
        if path(Path { empty: true, ..p })? != empty {
            return None;
        }
        let revisited = path(Path {
            child_seen: true,
            ..p
        })?;
        if if cascade {
            revisited != recursive
        } else {
            revisited != duplicate
        } {
            return None;
        }
    }
    Some((cascade, all))
}

// Paging is a property of the output loop, never of the join. Only a fresh
// local array consumed by a single document-to-HTML loop can be paged. The
// row markup, column order and actual values still come from the KS renderer.
fn pageable(code: &Program, next: usize, key: &str, argc: usize) -> Option<()> {
    let ops = &code.instructions;
    let before = next.checked_sub(argc + 2)?;
    let init = ops.get(before.checked_sub(8)?..before)?;
    if init[0].text != key
        || init[1].text != "Array"
        || !init
            .iter()
            .map(|i| i.op)
            .eq([2, 2, 0x30, 0xb, 0x36, 0xb, 0x2c, 0xb])
        || init[2].number != 0
    {
        return None;
    }
    if !ops
        .get(before.checked_sub(9)?)?
        .text
        .trim_end()
        .ends_with("<tbody>")
    {
        return None;
    }
    let tail = ops.get(next..)?;
    if !tail.iter().take(32).map(|i| i.op).eq([
        0xb, 2, 2, 2, 0x2f, 0x2c, 0xb, 2, 0x2d, 2, 3, 0x2c, 0xb, 0x24, 2, 2, 0xc, 0x1b, 0x23, 2,
        0x21, 0xb, 0x23, 2, 2, 2, 2, 0x31, 0x30, 0xb, 0x2c, 0xb,
    ]) {
        return None;
    }
    let target = |k: usize| {
        let i = tail.get(k)?;
        code.jump((i.end as i64 + i.number as i64).try_into().ok()?)
            .ok()?
            .checked_sub(next)
    };
    let end = target(18)?;
    let idx = &tail[7].text;
    let len = &tail[1].text;
    let doc = &tail[23].text;
    if HashSet::from([idx.as_str(), len.as_str(), key, doc.as_str()]).len() != 4
        || [9, 14, 19, 26].iter().any(|&i| tail[i].text != *idx)
        || tail[15].text != *len
        || tail[2].text != key
        || tail[25].text != key
        || tail[3].text != "length"
        || tail[10].number != 0
        || tail[24].text != "Document"
        || tail[28].number != 1
        || target(17)? != 23
        || target(22)? != 13
        || !(34..=350).contains(&end)
        || tail.get(end - 1)?.op != 0x23
        || target(end - 1)? != 19
        || tail.get(end)?.op != 1
        || !tail[end].text.trim_start().starts_with("</tbody>")
        || tail.get(end + 1)?.op != 0x25
        || tail.get(end + 2)?.op != 0x27
    {
        return None;
    }
    let mut at = 32;
    let mut identity = false;
    while at < end - 1 {
        if tail[at].op == 1 {
            at += 1;
            continue;
        }
        let string = tail[at].op == 0x34;
        if string {
            at += 1;
        }
        let chunk = tail.get(at..at + 3)?;
        if chunk[0].op != 2
            || chunk[0].text != *doc
            || chunk[1].op != 2
            || chunk[2].op != 0x2f
            || !matches!(
                chunk[1].text.as_str(),
                "NumDoc" | "Volume" | "Name" | "AreaName" | "Area"
            )
        {
            return None;
        }
        identity |= chunk[1].text == "NumDoc";
        at += 3;
        if string {
            if tail.get(at)?.op != 4 {
                return None;
            }
            at += 1;
            if tail.get(at)?.op == 2 {
                if !tail
                    .get(at..at + 5)?
                    .iter()
                    .map(|i| i.op)
                    .eq([2, 0x2f, 0x34, 0x34, 0x2a])
                    || tail[at].text != "replace"
                    || tail[at + 4].number != 2
                {
                    return None;
                }
                at += 5;
            }
        }
        if tail.get(at)?.op != 0x15 {
            return None;
        }
        at += 1;
    }
    (identity && at == end - 1).then_some(())
}
struct Plan {
    oid: u32,
    scope: u32,
    output: Object,
    cascade: bool,
    all: bool,
    table: bool,
}
fn plan(rt: &Runtime<'_>, code: &Program, next: usize, stack: &[Cell<'_>]) -> Option<Plan> {
    let [Cell::Name(target), inputs @ ..] = stack else {
        return None;
    };
    let mut root = None;
    let mut dest = None;
    let mut params = Vec::new();
    // A second read of a computed member could be observable.
    for input in inputs {
        let v = match input {
            Cell::Name(n) => rt.get(n).ok()?,
            Cell::Value(v) => v.clone(),
            _ => return None,
        };
        params.push(match v {
            Value::Document(id, 0, _) if root.is_none() => {
                root = Some(id);
                Data::Root
            }
            Value::Array(o) if dest.is_none() => {
                let Cell::Name(n) = input else {
                    return None;
                };
                if shared_graph::is_shared(&o) {
                    return None;
                }
                {
                    let data = o.try_borrow().ok()?;
                    if data.len() != 1
                        || !matches!(data.get("length"), Some(Value::Number(Number::Integer(0))))
                    {
                        return None;
                    }
                }
                dest = Some((o, *n));
                Data::Seen
            }
            s => Data::scalar(&s)?,
        });
    }
    let oid = root?;
    let (output, key) = dest?;
    let (Value::Function(f), None) = rt.name_for_call(target).ok()? else {
        return None;
    };
    let (cascade, all) = shape(rt, &f, &params)?;
    let table = rt.preview_request.is_some() && pageable(code, next, key, inputs.len()).is_some();
    Some(Plan {
        oid,
        scope: 0,
        output,
        cascade,
        all,
        table,
    })
}
impl Runtime<'_> {
    pub(super) fn fold_reference_join(
        &mut self,
        prog: &Program,
        next: usize,
        stack: &[Cell<'_>],
    ) -> Result<bool, Fault> {
        if self.dbhost.is_none()
            || self.instruction_limit.is_some()
            || self.scheduled_request
            || !self.with_objects.is_empty()
            || !crate::ks_policy::enabled(crate::ks_policy::Shortcut::DeleteTraversal)
        {
            return Ok(false);
        }
        let Some(Plan {
            oid,
            scope,
            output,
            cascade,
            all,
            table,
        }) = plan(self, prog, next, stack)
        else {
            return Ok(false);
        };
        self.materialize_reference_join(oid, scope, &output, cascade, all, table)
    }
}
