//! Elide repeated empty rows in large, materialized HTML result sets.
//!
//! Observe the ordinary first two rows. Then prove a narrow invariant over
//! the live bytecode, including calls to user functions. Row values are opaque:
//! reading one, calling an unknown host API, writing a second property, or
//! reaching a different branch for a later counter must fall back to KS.
//! The proof runs on private frames and never invokes the functions it checks.
use super::*;
use crate::ks::{
    compiled::{Instruction, Program},
    host::Handle,
};

#[derive(Clone)]
enum Data {
    Known(Value),
    Row,
    Index,
    Ordinal,
    NoCells,
    RowsEnd(Object),
    Last(Object),
    Previous(Object),
    Empty(Object),
}
impl Data {
    fn known(self) -> Option<Value> {
        if let Self::Known(v) = self {
            Some(v)
        } else {
            None
        }
    }
    fn scalar(self) -> Option<Value> {
        let v = self.known()?;
        matches!(
            v,
            Value::Number(_) | Value::Null | Value::Bool(_) | Value::String(_)
        )
        .then_some(v)
    }
    fn truth(self) -> Option<bool> {
        Some(self.scalar()?.truth())
    }
}
#[derive(Clone)]
enum Slot {
    Data(Data),
    Name(String),
    Field(Value, String),
    CopyStyle(Object, String, bool),
}
struct Frame {
    env: Vec<Object>,
    locals: HashMap<String, Data>,
}
impl Frame {
    fn lookup(&self, vm: &Runtime<'_>, key: &str) -> Option<Data> {
        if let Some(v) = self.locals.get(key) {
            return Some(v.clone());
        }
        for scope in self.env.iter().skip(1).rev() {
            if let Some(v) = scope.try_borrow().ok()?.get(key) {
                if shared_graph::is_shared(scope) {
                    return None;
                }
                return Some(Data::Known(v.clone()));
            }
        }
        let global = self.env.first()?;
        if !Rc::ptr_eq(global, vm.scopes.first()?) || vm.scheduled_request {
            return None;
        }
        if vm
            .scopes
            .iter()
            .skip(1)
            .any(|s| s.borrow().contains_key(key))
        {
            return None;
        }
        let value = vm.get(key).ok()?;
        Some(Data::Known(value))
    }
}
#[derive(Clone)]
struct Counter {
    object: Object,
    key: String,
    start: i64,
}
impl Counter {
    fn matches(&self, object: &Object, key: &str) -> bool {
        Rc::ptr_eq(&self.object, object) && self.key == key
    }
}
struct Check<'a, 'b> {
    vm: &'a mut Runtime<'b>,
    cursor: Option<&'a Handle>,
    ordinal: usize,
    locals_only: bool,
    counter: Option<Counter>,
    written: bool,
    parity: i64,
    output: String,
    budget: u32,
    table: Option<Object>,
    styles: u8,
}
fn branch(i: &Instruction, program: &Program) -> Option<usize> {
    program
        .jump((i.end as i64 + i.number as i64).try_into().ok()?)
        .ok()
}
fn row(s: &str) -> bool {
    let s = s.trim();
    let Some(rest) = s
        .strip_prefix("<tr >")
        .or_else(|| s.strip_prefix("<tr>"))
        .or_else(|| s.strip_prefix("<tr class=\"even\">"))
    else {
        return false;
    };
    rest.trim() == "</tr>"
}
fn collection(obj: &Object, kind: &str) -> bool {
    obj.borrow()
        .get("\0report_collection")
        .is_some_and(|v| v.text() == kind)
}
fn blank_rows(obj: &Object) -> Option<usize> {
    let len = match obj.borrow().get("length")? {
        Value::Number(Number::Integer(n)) => usize::try_from(*n).ok()?,
        _ => return None,
    };
    if len < 2 || len > 3 || !collection(obj, "rows") || shared_graph::is_shared(obj) {
        return None;
    }
    let items = obj.try_borrow().ok()?;
    for i in 0..len {
        let Value::Object(row) = items.get(&i.to_string())? else {
            return None;
        };
        if !collection(row, "cells") || shared_graph::is_shared(row) {
            return None;
        }
        let row = row.try_borrow().ok()?;
        if !matches!(row.get("length"), Some(Value::Number(Number::Integer(0))))
            || row.keys().any(|k| k.parse::<usize>().is_ok())
        {
            return None;
        }
    }
    Some(len)
}
fn unchanged(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(Number::Integer(x)), Value::Number(Number::Integer(y))) => x == y,
        _ => false,
    }
}
impl Check<'_, '_> {
    fn resolve(&self, slot: Slot, f: &Frame) -> Option<Data> {
        match slot {
            Slot::Data(v) => Some(v),
            Slot::CopyStyle(..) => None,
            Slot::Name(n) => f.lookup(self.vm, &n),
            Slot::Field(Value::Object(obj), key) if !shared_graph::is_shared(&obj) => {
                if collection(&obj, "rows") {
                    if key != "length" || self.table.is_some() {
                        return None;
                    }
                    return Some(Data::RowsEnd(obj));
                }
                if collection(&obj, "cells") {
                    return None;
                }
                if self.counter.as_ref().is_some_and(|c| c.matches(&obj, &key)) {
                    return (!self.written).then_some(Data::Index);
                }
                Some(Data::Known(
                    Runtime::property(&obj, &key).ok()?.unwrap_or(Value::Null),
                ))
            }
            Slot::Field(Value::Array(a), key)
                if key == "length" && !shared_graph::is_shared(&a) =>
            {
                Some(Data::Known(self.vm.member(Value::Array(a), key).ok()?))
            }
            _ => None,
        }
    }
    fn binary(&mut self, op: u16, l: Data, r: Data) -> Option<Data> {
        let bool_val = |v| Some(Data::Known(Value::Bool(v)));
        match (l, r) {
            (Data::RowsEnd(obj), Data::Known(Value::Number(Number::Integer(1)))) if op == 5 => {
                Some(Data::Last(obj))
            }
            (Data::Previous(_), Data::Known(Value::Null)) if matches!(op, 0x13 | 0x14) => {
                bool_val(op == 0x14)
            }
            (Data::Ordinal, Data::Known(Value::Number(Number::Integer(n)))) => match op {
                8 if n == 2 => Some(Data::Known(Value::integer(self.parity))),
                0xc if n <= i64::try_from(self.ordinal).ok()? => bool_val(false),
                _ => None,
            },
            (Data::Row, Data::Known(Value::Null)) | (Data::Known(Value::Null), Data::Row)
                if matches!(op, 0x13 | 0x14) =>
            {
                bool_val(op == 0x14)
            }
            (Data::Index, Data::Known(Value::Number(Number::Integer(n)))) => {
                let c = self.counter.as_ref()?;
                match op {
                    8 if n == 2 => Some(Data::Known(Value::integer((c.start + self.parity) % 2))),
                    0x13 | 0x14 if n < c.start => bool_val(op == 0x14),
                    _ => None,
                }
            }
            (Data::Known(Value::Array(a)), Data::Known(Value::Null))
                if matches!(op, 0x13 | 0x14) =>
            {
                bool_val(
                    self.vm
                        .binary_values(
                            compiled_runtime::binary_name(op).ok()?,
                            Value::Array(a),
                            Value::Null,
                        )
                        .ok()?
                        .truth(),
                )
            }
            (a, b) => {
                let v = self
                    .vm
                    .binary_values(
                        compiled_runtime::binary_name(op).ok()?,
                        a.scalar()?,
                        b.scalar()?,
                    )
                    .ok()?;
                Some(Data::Known(v))
            }
        }
    }
    fn call(&mut self, f: &Frame, target: Slot, args: Vec<Data>, depth: u8) -> Option<Data> {
        if let Slot::Field(Value::Object(obj), key) = &target {
            if key == "Add" && collection(obj, "rows") {
                let [Data::Known(Value::Number(Number::Integer(0))), Data::RowsEnd(rows)] =
                    args.as_slice()
                else {
                    return None;
                };
                if !Rc::ptr_eq(obj, rows) || self.table.is_some() {
                    return None;
                }
                blank_rows(obj)?;
                self.table = Some(obj.clone());
                return Some(Data::Empty(obj.clone()));
            }
        }
        let owner = match &target {
            Slot::Field(Value::Host(h), key)
                if self.cursor.is_some_and(|c| h.same(c)) && key == "getObject" =>
            {
                return matches!(
                    args.as_slice(),
                    [Data::Known(Value::Number(Number::Integer(1)))]
                )
                .then_some(Data::Row);
            }
            Slot::Field(v, _) => Data::Known(v.clone()),
            Slot::Name(_) => f.lookup(self.vm, "this")?,
            _ => return None,
        };
        let Value::Function(fun) = self.resolve(target, f)?.known()? else {
            return None;
        };
        let [Stmt::Compiled(code, pc)] = fun.body.as_slice() else {
            return None;
        };
        if depth >= 7
            || fun.params.len() > 32
            || fun.local_assignments
            || fun.activation_args.is_some()
        {
            return None;
        }
        let mut inner = Frame {
            env: fun.env.as_ref().clone(),
            locals: HashMap::new(),
        };
        inner.locals.insert("this".into(), owner);
        if let Some(n) = &fun.name {
            inner
                .locals
                .insert(n.clone(), Data::Known(Value::Function(fun.clone())));
        }
        for (i, name) in fun.params.iter().enumerate() {
            inner.locals.insert(
                name.clone(),
                args.get(i).cloned().unwrap_or(Data::Known(Value::Null)),
            );
        }
        self.run(&mut inner, code, *pc, None, depth + 1)
    }
    fn run(
        &mut self,
        f: &mut Frame,
        code: &Program,
        mut pc: usize,
        stop: Option<usize>,
        depth: u8,
    ) -> Option<Data> {
        let mut stack: Vec<Slot> = Vec::new();
        loop {
            if stop == Some(pc) {
                return stack.is_empty().then_some(Data::Known(Value::Null));
            }
            self.budget = self.budget.checked_sub(1)?;
            let i = code.instructions.get(pc)?;
            pc += 1;
            let value = match i.op {
                1 => {
                    self.output.push_str(&i.text);
                    continue;
                }
                2 => {
                    stack.push(Slot::Name(i.text.clone()));
                    continue;
                }
                3 => Value::integer(i.number as i64),
                4 | 5 | 8 | 0xc | 0xd | 0x13 | 0x14 => {
                    let b = self.resolve(stack.pop()?, f)?;
                    let a = self.resolve(stack.pop()?, f)?;
                    stack.push(Slot::Data(self.binary(i.op, a, b)?));
                    continue;
                }
                9 | 0x2c => {
                    let source = stack.pop()?;
                    if let Slot::CopyStyle(a, attr, false) = &source {
                        let Slot::CopyStyle(b, dst, true) = stack.pop()? else {
                            return None;
                        };
                        if i.op != 9
                            || attr != &dst
                            || !Rc::ptr_eq(a, &b)
                            || code.instructions.get(pc)?.op != 0xb
                        {
                            return None;
                        }
                        self.styles |= if dst == "Gap" { 1 } else { 2 };
                        stack.push(Slot::Data(Data::Known(Value::Null)));
                        continue;
                    }
                    let v = self.resolve(source, f)?;
                    let Slot::Name(name) = stack.pop()? else {
                        return None;
                    };
                    if i.op == 9 && !f.locals.contains_key(&name) {
                        return None;
                    }
                    if depth == 0
                        && !self.locals_only
                        && !unchanged(
                            &f.locals.get(&name)?.clone().scalar()?,
                            &v.clone().scalar()?,
                        )
                    {
                        return None;
                    }
                    f.locals.insert(name, v.clone());
                    stack.push(Slot::Data(v));
                    continue;
                }
                0xb => {
                    stack.pop()?;
                    continue;
                }
                0x15 => {
                    let text = self.resolve(stack.pop()?, f)?.scalar()?.text();
                    let out = self.vm.http_output.try_borrow().ok()?;
                    if matches!(out.get("Escape"), Some(Value::Function(_))) {
                        let chars = out.get("escapeStr").map(Value::text).unwrap_or_default();
                        if text.chars().any(|ch| chars.contains(ch)) {
                            return None;
                        }
                    }
                    self.output.push_str(&text);
                    continue;
                }
                0x19 => {
                    stack.push(stack.last()?.clone());
                    continue;
                }
                0x1a | 0x1b => {
                    if self.resolve(stack.pop()?, f)?.truth()? == (i.op == 0x1b) {
                        pc = branch(i, code)?
                    }
                    continue;
                }
                0x1d => Value::Bool(!self.resolve(stack.pop()?, f)?.truth()?),
                0x21 if !self.locals_only => {
                    let Slot::Field(Value::Object(obj), key) = stack.pop()? else {
                        return None;
                    };
                    if self.written
                        || shared_graph::is_shared(&obj)
                        || key.starts_with('\0')
                        || code.instructions.get(pc)?.op != 0xb
                    {
                        return None;
                    }
                    let Value::Number(Number::Integer(start)) =
                        obj.try_borrow().ok()?.get(&key)?.clone()
                    else {
                        return None;
                    };
                    if start < 0
                        || self
                            .counter
                            .as_ref()
                            .is_some_and(|c| !c.matches(&obj, &key))
                    {
                        return None;
                    }
                    self.written = true;
                    self.counter = Some(Counter {
                        object: obj,
                        key,
                        start,
                    });
                    Value::Null
                }
                0x23 => {
                    pc = branch(i, code)?;
                    continue;
                }
                0x24 => continue,
                0x25 => Value::Null,
                0x26 => Value::Bool(i.number != 0),
                0x27 if depth > 0 => return self.resolve(stack.pop()?, f),
                0x2a if !self.locals_only => {
                    let first = stack.len().checked_sub(usize::try_from(i.number).ok()?)?;
                    let args = stack
                        .drain(first..)
                        .map(|v| self.resolve(v, f))
                        .collect::<Option<Vec<_>>>()?;
                    let target = stack.pop()?;
                    let data = self.call(f, target, args, depth)?;
                    stack.push(Slot::Data(data));
                    continue;
                }
                0x2d if depth > 0 || self.locals_only => {
                    let Slot::Name(n) = stack.pop()? else {
                        return None;
                    };
                    f.locals.entry(n).or_insert(Data::Known(Value::Null));
                    continue;
                }
                0x2e => f.lookup(self.vm, "this")?.known()?,
                0x2f => {
                    let Slot::Name(key) = stack.pop()? else {
                        return None;
                    };
                    match self.resolve(stack.pop()?, f)? {
                        Data::Known(base) => stack.push(Slot::Field(base, key)),
                        Data::Previous(obj) if matches!(key.as_str(), "Gap" | "Margin") => {
                            stack.push(Slot::CopyStyle(obj, key, false))
                        }
                        Data::Empty(obj) if matches!(key.as_str(), "Gap" | "Margin") => {
                            stack.push(Slot::CopyStyle(obj, key, true))
                        }
                        _ => return None,
                    }
                    continue;
                }
                0x31 => {
                    let index = self.resolve(stack.pop()?, f)?;
                    if matches!(index, Data::Ordinal) && self.locals_only {
                        let Value::Object(rows) = self.resolve(stack.pop()?, f)?.known()? else {
                            return None;
                        };
                        if !Rc::ptr_eq(&rows, self.table.as_ref()?) {
                            return None;
                        }
                        stack.push(Slot::Data(Data::NoCells));
                        continue;
                    }
                    let Data::Last(rows) = index else { return None };
                    let Value::Object(o) = self.resolve(stack.pop()?, f)?.known()? else {
                        return None;
                    };
                    if !Rc::ptr_eq(&o, &rows) {
                        return None;
                    }
                    blank_rows(&o)?;
                    stack.push(Slot::Data(Data::Previous(o)));
                    continue;
                }
                0x34 => Value::String(i.text.clone().into()),
                0x35 if self.locals_only => {
                    if !matches!(self.resolve(stack.pop()?, f)?, Data::NoCells)
                        || !matches!(stack.pop()?, Slot::Name(_))
                    {
                        return None;
                    }
                    if !matches!(
                        stack.last(),
                        Some(Slot::Data(Data::Known(Value::Number(Number::Integer(0)))))
                    ) {
                        return None;
                    }
                    Value::Bool(false)
                }
                _ => return None,
            };
            stack.push(Slot::Data(Data::Known(value)));
        }
    }
}
impl Runtime<'_> {
    // When the only consumer is an empty HTML row renderer, prove both
    // paths and let KS execute the final iteration to set all its locals.
    // All other consumers see a normal, logically complete collection.
    pub(super) fn fold_html_rows(
        &mut self,
        program: &Program,
        pc: usize,
        stack: &mut [compiled_runtime::Cell<'_>],
    ) -> Option<()> {
        use compiled_runtime::Cell;
        if self.instruction_limit.is_some()
            || self.profile_functions
            || self.output_stream.is_some()
        {
            return None;
        }
        let [.., Cell::Enumerator(Enumeration::Array { object, next }), Cell::Name(key), Cell::Name(source)] =
            stack
        else {
            return None;
        };
        if *next != 3
            || !object.borrow().contains_key("\0empty_rows")
            || shared_graph::is_shared(object)
        {
            return None;
        }
        let scope = self.scopes.last()?.clone();
        if shared_graph::is_shared(&scope) || self.scopes.len() < 2 {
            return None;
        }
        let local = scope.try_borrow().ok()?;
        let Value::Object(binding) = local.get(*source)? else {
            return None;
        };
        if !Rc::ptr_eq(binding, object) || !local.contains_key(*key) || *source == *key {
            return None;
        }
        let len = object.borrow().get("length")?.number().ok()? as usize;
        if len < 10_000
            || object
                .borrow()
                .keys()
                .any(|k| k.parse::<usize>().is_ok_and(|i| i >= *next))
        {
            return None;
        }
        let [yes, no, ..] = program.instructions.get(pc + 1..)? else {
            return None;
        };
        if yes.op != 0x1b || no.op != 0x23 {
            return None;
        }
        let start = branch(yes, program)?;
        let stop = pc.checked_sub(3)?;
        if start != pc + 3 || program.instructions[stop].op != 0x24 {
            return None;
        }
        let mut suffix = String::new();
        for parity in [1, 0] {
            let mut frame = Frame {
                env: self.scopes[..self.scopes.len() - 1].to_vec(),
                locals: local
                    .iter()
                    .map(|(k, v)| (k.clone(), Data::Known(v.clone())))
                    .collect(),
            };
            frame.locals.insert((*key).to_owned(), Data::Ordinal);
            let mut check = Check {
                vm: self,
                cursor: None,
                ordinal: *next,
                locals_only: true,
                styles: 0,
                counter: None,
                written: false,
                parity,
                output: String::new(),
                budget: 256,
                table: Some(object.clone()),
            };
            check.run(&mut frame, program, start, Some(stop), 0)?;
            if !row(&check.output)
                || !matches!(frame.locals.get(*key), Some(Data::Ordinal))
                || !matches!(frame.locals.get(*source),Some(Data::Known(Value::Object(o))) if Rc::ptr_eq(o,object))
            {
                return None;
            }
            suffix.push_str(&check.output);
        }
        if let Some(bytes) = self.binary_output.as_mut() {
            if !suffix.is_ascii() || !bytes.ends_with(suffix.as_bytes()) {
                return None;
            }
            bytes.truncate(bytes.len() - suffix.len());
        } else {
            if !self.output.ends_with(&suffix) {
                return None;
            }
            self.output.truncate(self.output.len() - suffix.len());
        }
        *next = len - 1;
        Some(())
    }
    pub(super) fn fold_cursor(&mut self, program: &Program, pc: usize) -> Option<usize> {
        let [name, method, dot, call, yes, no, ..] = program.instructions.get(pc + 1..)? else {
            return None;
        };
        if method.op != 2
            || method.text != "next"
            || name.op != 2
            || dot.op != 0x2f
            || call.op != 0x2a
            || call.number != 0
            || yes.op != 0x1b
            || no.op != 0x23
        {
            return None;
        }
        if self.instruction_limit.is_some()
            || self.profile_functions
            || !crate::ks_policy::enabled(crate::ks_policy::Shortcut::EmptyRegistry)
        {
            return None;
        }
        let local = self.scopes.last()?.clone();
        let Value::Host(cursor @ Handle::Rows(_)) =
            local.try_borrow().ok()?.get(&name.text)?.clone()
        else {
            return None;
        };
        let Handle::Rows(rows) = &cursor else {
            return None;
        };
        let remaining = rows.inspect(|r| r.materialized_tail())?;
        let start = branch(yes, program)?;
        let exit = branch(no, program)?;
        if start != pc + 7
            || exit <= start
            || shared_graph::is_shared(&local)
            || self.scopes.len() < 2
        {
            return None;
        }
        if self.output_stream.is_some() || self.binary_output.is_some() {
            return None;
        }
        let mut counter = None;
        let mut suffix = String::new();
        let mut table: Option<Object> = None;
        // Discovery identifies the sole induction variable. The following two
        // passes prove independence for both possible parities, with the exact
        // same property identity and no other externally observable writes.
        for phase in [-1, 0, 1] {
            let mut frame = Frame {
                env: self.scopes[..self.scopes.len() - 1].to_vec(),
                locals: local
                    .try_borrow()
                    .ok()?
                    .iter()
                    .map(|(k, v)| (k.clone(), Data::Known(v.clone())))
                    .collect(),
            };
            let mut check = Check {
                vm: self,
                cursor: Some(&cursor),
                ordinal: 0,
                locals_only: false,
                styles: 0,
                counter: counter.take(),
                written: false,
                parity: phase,
                output: String::new(),
                budget: 512,
                table: None,
            };
            check.run(&mut frame, program, start, Some(pc), 0)?;
            if !check.written {
                return None;
            }
            if let Some(obj) = check.table {
                if check.styles != 3
                    || !check.output.is_empty()
                    || table.as_ref().is_some_and(|x| !Rc::ptr_eq(x, &obj))
                {
                    return None;
                }
                if phase >= 0 && table.is_none() {
                    return None;
                }
                table = Some(obj);
            } else if table.is_some() || !row(&check.output) {
                return None;
            }
            if phase >= 0 {
                suffix.push_str(&check.output);
            }
            counter = check.counter;
        }
        let counter = counter?;
        let last = counter.start.checked_add(remaining)?;
        if table.is_none()
            && (!self.output.ends_with(&suffix)
                || !self
                    .output
                    .strip_suffix(&suffix)?
                    .trim_end()
                    .ends_with("<tbody>"))
        {
            return None;
        }
        let mut object = counter.object.try_borrow_mut().ok()?;
        let value = object.get_mut(&counter.key)?;
        if !unchanged(value, &Value::integer(counter.start)) {
            return None;
        }
        if let Some(t) = table.as_ref() {
            if Rc::ptr_eq(t, &counter.object) {
                return None;
            }
            let at = blank_rows(t)?;
            let len = remaining
                .checked_add(at as i64)
                .filter(|v| *v <= u32::MAX as i64)?;
            let mut m = t.try_borrow_mut().ok()?;
            let Value::Object(sample) = m.get(&(at - 1).to_string())? else {
                return None;
            };
            let style = sample.try_borrow().ok()?;
            let mut items = HashMap::new();
            for key in ["Gap", "Margin"] {
                let v = style.get(key).cloned().unwrap_or(Value::Null);
                if !matches!(v, Value::Null | Value::Number(_)) {
                    return None;
                }
                items.insert(key.to_string(), v);
            }
            drop(style);
            rows.borrow_mut().consume_tail(remaining)?;
            m.insert(
                "\0empty_rows".into(),
                Value::Object(Rc::new(RefCell::new(items))),
            );
            m.insert("length".into(), Value::integer(len));
        } else {
            rows.borrow_mut().consume_tail(remaining)?;
        }
        *value = Value::integer(last);
        self.output.truncate(self.output.len() - suffix.len());
        Some(exit)
    }
}
