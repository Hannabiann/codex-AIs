use super::*;
use crate::ks::compiled::Program;

#[derive(Clone)]
enum Cell<'p> {
    Value(Value),
    // Names belong to the immutable decoded program, which outlives this
    // invocation's operand stack. Reusing them avoids an allocation for every
    // name instruction, including every iteration of a KS loop.
    Name(&'p str),
    // Preserve the delete-specific type check before converting a subscript
    // to a property name. Reads of that same subscript can still be valid.
    Member(Value, String, bool),
    Enumerator(Enumeration),
}
impl Cell<'_> {
    fn into_value(self, runtime: &Runtime<'_>) -> Result<Value, Fault> {
        match self {
            Self::Value(v) => Ok(v),
            Self::Enumerator(_) => Err("compiled iterator used as a value".into()),
            Self::Name(n) => runtime.get(n),
            Self::Member(v, k, _) => runtime.member(v, k),
        }
    }
    fn value(&self, runtime: &Runtime<'_>) -> Result<Value, Fault> {
        match self {
            Self::Value(v) => Ok(v.clone()),
            Self::Enumerator(_) => Err("compiled iterator used as a value".into()),
            Self::Name(n) => runtime.get(n),
            Self::Member(v, k, _) => runtime.member(v.clone(), k.clone()),
        }
    }
    fn set(&self, runtime: &mut Runtime<'_>, value: Value, declare: bool) -> Result<(), Fault> {
        match self {
            Self::Name(n) if declare => {
                runtime.declare((*n).to_owned(), value);
                Ok(())
            }
            Self::Name(n) => runtime.set(n, value),
            Self::Member(v, k, _) => runtime.assign_member(v.clone(), k.clone(), value),
            _ => Err("compiled KS assignment requires a reference".into()),
        }
    }
    fn label(&self) -> String {
        match self {
            Self::Name(n) => (*n).to_owned(),
            Self::Member(_, n, _) => n.clone(),
            _ => "expression".into(),
        }
    }
}
fn pop<'p>(stack: &mut Vec<Cell<'p>>) -> Result<Cell<'p>, Fault> {
    stack
        .pop()
        .ok_or_else(|| "KS bytecode stack underflow".into())
}
enum Completion {
    Flow(Flow),
    Jump(usize),
    FinallyJump(usize),
    Throw(Value, usize),
    Return(Value, usize),
}
#[derive(PartialEq)]
enum Region { Try, Catch, Finally }
struct Handler {
    start: usize,
    catch: usize,
    finally: Option<usize>,
    end: usize,
    depth: usize,
    caught_depth: usize,
    region: Region,
    pending: Option<Completion>,
    pending_diagnostic: Option<Rc<String>>,
    caught_origin: Option<usize>,
    explicit_catch: bool,
    caught: bool,
}
impl Handler {
    fn contains(&self, pc: usize) -> bool {
        let (start, end) = match self.region {
            Region::Try => (self.start, self.catch),
            Region::Catch => (self.catch, self.finally.unwrap_or(self.end)),
            Region::Finally => (self.finally.unwrap(), self.end),
        };
        (start..end).contains(&pc)
    }
}
impl Runtime<'_> {
    pub(super) fn compiled_expression(
        &mut self,
        values: Vec<Value>,
        expression: Expr,
    ) -> Result<Value, Fault> {
        let scope = values
            .into_iter()
            .enumerate()
            .map(|(i, v)| (format!("\0compiled{i}"), v))
            .collect();
        self.scopes.push(Rc::new(RefCell::new(scope)));
        let result = self.eval(&expression);
        self.scopes.pop();
        result
    }
    pub(super) fn compiled(&mut self, program: &Arc<Program>, entry: usize) -> Result<Flow, Fault> {
        let caught_depth = self.caught.len();
        let with_depth = self.with_objects.len();
        let result = self.compiled_inner(program, entry);
        self.caught.truncate(caught_depth);
        self.with_objects.truncate(with_depth);
        result
    }
    fn compiled_inner(&mut self, program: &Arc<Program>, entry: usize) -> Result<Flow, Fault> {
        let mut stack: Vec<Cell<'_>> = Vec::new();
        let mut pc = entry;
        let mut compound = false;
        let mut handlers: Vec<Handler> = Vec::new();
        let mut with_regions: Vec<(usize, usize, usize)> = Vec::new();
        let arg = |i| Box::new(Expr::Name(format!("\0compiled{i}")));
        loop {
            while let Some(&(start, end, depth)) = with_regions.last() {
                if (start..=end).contains(&pc) { break; }
                self.with_objects.truncate(depth);
                with_regions.pop();
            }
            self.tick()?;
            let i = program
                .instructions
                .get(pc)
                .ok_or("compiled KS fell off program")?;
            pc += 1;
            let result: Result<Option<Completion>, Fault> = (|| {
                let mut push = None;
                match i.op {
                    0 => return Ok(Some(Completion::Flow(Flow::Next))),
                    1 => self.write(&i.text)?,
                    2 => stack.push(Cell::Name(&i.text)),
                    3 => push = Some(Value::integer(i.number as i64)),
                    0x3f => push = Some(Value::real(i.real)),
                    0x56 => push = Some(Value::integer(i.integer)),
                    4..=8 | 0xc..=0x14 | 0x16..=0x18 | 0x4c..=0x4f => {
                        let b = pop(&mut stack)?.into_value(self)?;
                        let target = pop(&mut stack)?;
                        let a = target.value(self)?;
                        let op = match i.op {
                            4 => "+",
                            5 => "-",
                            6 => "*",
                            7 => "/",
                            8 => "%",
                            0xc => "<",
                            0xd => ">",
                            0xe => "<=",
                            0xf => ">=",
                            0x10 => "<<",
                            0x11 => ">>",
                            0x12 => ">>>",
                            0x13 => "==",
                            0x14 => "!=",
                            0x16 => "|",
                            0x17 => "&",
                            0x18 => "^",
                            0x4c => "instanceof",
                            0x4d => "in",
                            0x4e => "===",
                            0x4f => "!==",
                            _ => {
                                return Err(
                                    format!("unverified compiled operator {:#x}", i.op).into()
                                )
                            }
                        };
                        let value = self.binary_values(op, a, b)?;
                        if compound {
                            target.set(self, value.clone(), false)?;
                            compound = false;
                        }
                        push = Some(value);
                    }
                    9 | 0x2c => {
                        let value = pop(&mut stack)?.into_value(self)?;
                        let target = pop(&mut stack)?;
                        target.set(self, value.clone(), i.op == 0x2c)?;
                        // Assignment evaluates to its right-hand value, even
                        // when a host property ignores or coerces the write.
                        // Re-reading the reference loses that value (notably
                        // `return f.property = x` inside f's activation).
                        push = Some(value);
                    }
                    0xa => compound = true,
                    0xb => {
                        pop(&mut stack)?;
                    }
                    0x15 => {
                        let value = pop(&mut stack)?.into_value(self)?;
                        self.write_filtered(&value.text())?;
                    }
                    0x19 | 0x36 => {
                        let value = stack
                            .last()
                            .cloned()
                            .ok_or("compiled KS duplicate on empty stack")?;
                        stack.push(value);
                    }
                    0x1a | 0x1b => {
                        let value = pop(&mut stack)?.into_value(self)?.truth();
                        if value == (i.op == 0x1b) {
                            return Ok(Some(Completion::Jump(program.jump((i.end as i64 + i.number as i64) as usize)?)));
                        }
                    }
                    0x1d => push = Some(Value::Bool(!pop(&mut stack)?.into_value(self)?.truth())),
                    0x1c | 0x1e | 0x40 => {
                        let value = pop(&mut stack)?.into_value(self)?;
                        let op = match i.op { 0x1c => "-", 0x1e => "~", _ => "typeof" };
                        push = Some(
                            self.compiled_expression(vec![value], Expr::Unary(op.into(), arg(0)))?,
                        );
                    }
                    0x1f..=0x22 => {
                        let target = pop(&mut stack)?;
                        let old = target.value(self)?;
                        if matches!(old,Value::Null){return Err(Fault::api(7002,"Increment requires a numeric value"));}
                        let new = self.binary_values("+", old.clone(), Value::integer(if matches!(i.op, 0x1f | 0x21) { 1 } else { -1 }))?;
                        target.set(
                            self,
                            new.clone(),
                            false,
                        )?;
                        push = Some(if i.op == 0x21 { old } else { new });
                    }
                    0x23 => return Ok(Some(Completion::Jump(program.jump((i.end as i64 + i.number as i64) as usize)?))),
                    0x3d | 0x3e => {
                        let target = program.jump((i.end as i64 - 2 + i.number as i64) as usize)?;
                        // The high bit marks break/continue escaping finally.
                        return Ok(Some(if i.offsets[0] & 0x8000 != 0 {
                            Completion::FinallyJump(target)
                        } else { Completion::Jump(target) }));
                    }
                    0x24 | 0x28 | 0x37 => {}
                    0x25 => push = Some(Value::Null),
                    0x26 => push = Some(Value::Bool(i.number != 0)),
                    0x27 => return Ok(Some(Completion::Flow(Flow::Return(pop(&mut stack)?.into_value(self)?)))),
                    0x2a | 0x30 => {
                        let mut args = Vec::new();
                        for _ in 0..i.number {
                            args.push(pop(&mut stack)?.into_value(self)?);
                        }
                        args.reverse();
                        let target = pop(&mut stack)?;
                        let label = target.label();
                        let value = if i.op == 0x30 {
                            let name = match &target {
                                Cell::Name(n) => (*n).to_owned(),
                                _ => return Err("compiled constructor must be named".into()),
                            };
                            let expressions = (0..args.len()).map(|j| *arg(j)).collect();
                            self.compiled_expression(
                                args,
                                Expr::Unary(
                                    "new".into(),
                                    Box::new(Expr::Call(Box::new(Expr::Name(name)), expressions)),
                                ),
                            )?
                        } else {
                            let mut receiver = match &target {
                                Cell::Member(v, _, _) => Some(v.clone()),
                                _ => None,
                            };
                            let callable = match &target {
                                Cell::Name(name) => {
                                    let (value, context) = self.name_for_call(name)?;
                                    receiver = context;
                                    value
                                }
                                Cell::Member(base, key, _) => self.member_for_call(base.clone(), key.clone())?,
                                _ => target.value(self)?,
                            };
                            if matches!(&callable, Value::Function(_)) && matches!(&receiver,
                                Some(Value::Array(_) | Value::Document(..) | Value::EditDocument(_) | Value::TempDocument(_))) {
                                receiver = None;
                            }
                            match callable {
                                Value::Function(f) => self.invoke(f, args, receiver, label)?,
                                f => self.call_host(f, args, receiver, label)?,
                            }
                        };
                        stack.push(Cell::Value(value));
                        if i.op == 0x30 {
                            push = Some(Value::Null);
                        }
                    }
                    0x2b => {
                        let b = pop(&mut stack)?;
                        let a = pop(&mut stack)?;
                        stack.push(b);
                        stack.push(a);
                    }
                    0x2d => {
                        let target = pop(&mut stack)?;
                        if let Cell::Name(n) = &target {
                            if !self.scopes.last().unwrap().borrow().contains_key(*n) {
                                target.set(self, Value::Null, true)?;
                            }
                        }
                    }
                    0x2e => push = Some(self.get("this")?),
                    0x2f | 0x31 => {
                        let key = pop(&mut stack)?;
                        let key = if i.op == 0x2f {
                            Value::String(key.label().into())
                        } else {
                            key.value(self)?
                        };
                        let base = pop(&mut stack)?.into_value(self)?;
                        let invalid_delete = Self::invalid_array_delete(&base, &key);
                        let key = Self::checked_property_key(&base, key)?;
                        stack.push(Cell::Member(base, key, invalid_delete));
                    }
                    0x32 => {
                        let object = pop(&mut stack)?.into_value(self)?;
                        let mut level = 1;
                        let mut end = None;
                        for (at, instruction) in program.instructions.iter().enumerate().skip(pc) {
                            match instruction.op { 0x32 => level += 1, 0x33 => level -= 1, _ => {} }
                            if level == 0 { end = Some(at); break; }
                        }
                        let end = end.ok_or("compiled with without end")?;
                        with_regions.push((pc, end, self.with_objects.len()));
                        self.enter_with(object)?;
                    }
                    0x33 => {
                        let (_, _, depth) = with_regions.pop().ok_or("compiled with end without start")?;
                        self.with_objects.truncate(depth);
                    }
                    0x41 => {
                        push = Some(match pop(&mut stack)? {
                            Cell::Name(name) => self.eval(&Expr::Unary("delete".into(), Box::new(Expr::Name(name.to_owned()))))?,
                            Cell::Member(base, key, invalid) => {
                                if invalid { return Err(boxed_scalar::mismatch()); }
                                self.delete_member(base, key)?
                            },
                            _ => return Err("compiled delete requires a reference".into()),
                        });
                    }
                    0x34 => push = Some(Value::String(i.text.clone().into())),
                    0x42 => {
                        pop(&mut stack)?.into_value(self)?;
                        push = Some(Value::Null);
                    }
                    0x39 => {
                        let mut value = pop(&mut stack)?.into_value(self)?;
                        let mut origin = pc - 1;
                        if matches!(value, Value::Null) {
                            if let Some(caught) = self.caught.last() { value = caught.clone(); }
                            if let Some(at) = handlers.iter().rev().find_map(|h| h.caught_origin) { origin = at; }
                        }
                        return Ok(Some(Completion::Throw(value, origin)));
                    }
                    0x55 | 0x5c => {
                        let (params, body) = program.function_body(pc, true)?;
                        let body=Stmt::Compiled(program.clone(),body);
                        let body=if i.op==0x5c{Stmt::Synchronized(Box::new(body))}else{body};
                        push = Some(self.function(
                            None,
                            params,
                            Arc::new(vec![body]),
                            true,
                            false, // 0x09 / 0x2c already distinguish assignment and declaration.
                        ));
                        pc = program.jump((i.end as i64 + i.number as i64) as usize)?;
                    }
                    0x3a => {
                        let catch = program.jump(i.at + 12 + i.offsets[0] as usize)?;
                        let finally = if i.offsets[1] == 0 { None } else {
                            Some(program.jump(i.at + 16 + i.offsets[1] as usize)?)
                        };
                        let end = program.jump(i.at + 20 + i.offsets[2] as usize)?;
                        if !(pc <= catch && catch < end) || finally.is_some_and(|f| f <= catch || f >= end) {
                            return Err("invalid compiled exception handler bounds".into());
                        }
                        handlers.push(Handler { start: pc, catch, finally, end, depth: stack.len(),
                            caught_depth: self.caught.len(), region: Region::Try, pending: None,
                            pending_diagnostic: None, caught_origin: None,
                            // try/finally without catch has a compiler-generated
                            // discard/null/rethrow block, not a user catch clause.
                            explicit_catch: !matches!(program.instructions.get(catch..catch + 3),
                                Some(code) if matches!(code[0].op, 0xb | 0x2d)
                                    && code[1].op == 0x25 && code[2].op == 0x39),
                            caught: false });
                    }
                    0x3b => {
                        let handler = handlers.last().ok_or("compiled catch without try")?;
                        return Ok(Some(Completion::Jump(handler.end)));
                    }
                    0x3c => {
                        let handler = handlers.last().ok_or("compiled handler end without try")?;
                        if handler.region == Region::Finally {
                            let handler = handlers.pop().unwrap();
                            self.caught.truncate(handler.caught_depth);
                            self.diagnostics.fault = handler.pending_diagnostic;
                            return Ok(Some(handler.pending.unwrap_or(Completion::Jump(handler.end))));
                        }
                        return Ok(Some(Completion::Jump(handler.end)));
                    }
                    0x35 => {
                        let source = pop(&mut stack)?.into_value(self)?;
                        let target = pop(&mut stack)?;
                        let cursor = stack.last_mut().ok_or("compiled for-in missing cursor")?;
                        if matches!(cursor, Cell::Value(Value::Number(Number::Integer(0)))) {
                            *cursor = Cell::Enumerator(self.enumerate(source)?);
                        }
                        let Cell::Enumerator(keys) = cursor else {
                            return Err("invalid compiled for-in cursor".into());
                        };
                        if let Some(key) = keys.next() {
                            target.set(self, key, false)?;
                            push = Some(Value::Bool(true));
                        } else {
                            push = Some(Value::Bool(false));
                        }
                    }
                    _ => {
                        return Err(format!("compiled KS opcode {:#x} not implemented", i.op).into())
                    }
                }
                if let Some(value) = push {
                    stack.push(Cell::Value(value));
                }
                Ok(None)
            })();
            let mut completion = match result {
                Ok(Some(completion)) => completion,
                Ok(None) => continue,
                Err(Fault::Host(e)) => {
                    self.diagnostic_bytecode(program, pc - 1, entry);
                    return Err(Fault::Host(format!(
                        "bytecode {:#x} (opcode {:#x}): {e}",
                        i.at, i.op
                    )))
                }
                Err(Fault::Script(value)) => Completion::Throw(value, pc - 1),
                Err(Fault::Return(value, depth)) => Completion::Return(value, depth),
            };
            loop {
                if let Some(handler) = handlers.last_mut() {
                    if matches!(&completion, Completion::Jump(target) | Completion::FinallyJump(target) if handler.contains(*target)) {
                        if let Completion::Jump(target) | Completion::FinallyJump(target) = completion { pc = target; }
                        break;
                    }
                    if let Completion::Throw(value, origin) = &completion {
                        if handler.region == Region::Try {
                            let value = match value {
                                Value::String(text) => Value::ScriptException(text.to_string()),
                                value => value.clone(),
                            };
                            self.caught.push(value.clone());
                            handler.region = Region::Catch;
                            handler.caught = handler.explicit_catch;
                            handler.caught_origin = Some(*origin);
                            stack.truncate(handler.depth);
                            stack.push(Cell::Value(value));
                            pc = handler.catch;
                            self.diagnostics.fault = None;
                            break;
                        }
                    }
                    if let Some(finally) = handler.finally.filter(|_| handler.region != Region::Finally) {
                        self.caught.truncate(handler.caught_depth);
                        handler.region = Region::Finally;
                        handler.pending = Some(completion);
                        handler.pending_diagnostic = self.diagnostics.fault.take();
                        stack.truncate(handler.depth);
                        pc = finally;
                        self.diagnostics.fault = None;
                        break;
                    }
                    let handler = handlers.pop().unwrap();
                    self.caught.truncate(handler.caught_depth);
                    if handler.region == Region::Finally {
                        match completion {
                            Completion::FinallyJump(_) if !handler.caught || matches!(handler.pending,
                                Some(Completion::Flow(Flow::Return(_)) | Completion::Return(..) | Completion::Throw(..))) => {
                                completion = handler.pending.unwrap_or(Completion::Jump(handler.end));
                                self.diagnostics.fault = handler.pending_diagnostic;
                            }
                            Completion::Flow(Flow::Return(_)) | Completion::Return(..) if !handler.caught => {
                                let cleanup_depth = match completion { Completion::Return(_, depth) => depth, _ => 0 };
                                match handler.pending {
                                Some(Completion::Flow(Flow::Return(value))) => {
                                    completion = Completion::Return(value, cleanup_depth + 1);
                                }
                                Some(Completion::Return(value, depth)) => {
                                    completion = Completion::Return(value, depth + cleanup_depth + 1);
                                }
                                _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                    continue;
                }
                match completion {
                    Completion::Flow(flow) => return Ok(flow),
                    Completion::Jump(target) | Completion::FinallyJump(target) => { pc = target; break; }
                    Completion::Return(value, depth) => return Err(Fault::Return(value, depth)),
                    Completion::Throw(value, origin) => {
                        let fault = Fault::Script(value);
                        if self.diagnostic_needed(&fault) {
                            self.diagnostic_bytecode(program, origin, entry);
                        }
                        return Err(fault);
                    }
                }
            }
        }
    }
}
