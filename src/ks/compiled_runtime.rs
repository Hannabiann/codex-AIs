use super::*;
use crate::ks::compiled::Program;

// Named and indexed calls use different KS dispatch on host objects.
// Keep this distinction until the reference is read, called or deleted.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Access {
    Named,
    Indexed,
    InvalidDelete,
}

impl Access {
    pub(super) fn new(indexed: bool, invalid_delete: bool) -> Self {
        if invalid_delete {Self::InvalidDelete} else if indexed {Self::Indexed} else {Self::Named}
    }
}

#[derive(Clone)]
pub(super) enum Cell<'p> {
    Value(Value),
    // Names belong to the immutable decoded program, which outlives this
    // invocation's operand stack. Reusing them avoids an allocation for every
    // name instruction, including every iteration of a KS loop.
    Name(&'p str),
    // Preserve the delete-specific type check before converting a subscript
    // to a property name. Reads of that same subscript can still be valid.
    Member(Value, String, Access),
    Enumerator(Enumeration),
}
impl Cell<'_> {
    pub(super) fn into_value(self, runtime: &mut Runtime<'_>) -> Result<Value, Fault> {
        match self {
            Self::Value(v) => Ok(v),
            Self::Enumerator(_) => Err("compiled iterator used as a value".into()),
            Self::Name(n) => runtime.get(n),
            Self::Member(v, k, _) => runtime.read_member(v, k),
        }
    }
    pub(super) fn value(&self, runtime: &mut Runtime<'_>) -> Result<Value, Fault> {
        match self {
            Self::Value(v) => Ok(v.clone()),
            Self::Enumerator(_) => Err("compiled iterator used as a value".into()),
            Self::Name(n) => runtime.get(n),
            Self::Member(v, k, _) => runtime.read_member(v.clone(), k.clone()),
        }
    }
    pub(super) fn set(&self, runtime: &mut Runtime<'_>, value: Value, declare: bool) -> Result<(), Fault> {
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
    pub(super) fn label(&self) -> String {
        match self {
            Self::Name(n) => (*n).to_owned(),
            Self::Member(_, n, _) => n.clone(),
            _ => "expression".into(),
        }
    }
}
pub(super) fn pop<'p>(stack: &mut Vec<Cell<'p>>) -> Result<Cell<'p>, Fault> {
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
pub(super) fn binary_name(opcode: u16) -> Result<&'static str, Fault> {
    Ok(match opcode {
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
                format!("unverified compiled operator {:#x}", opcode).into()
            )
        }
    })
}

impl Runtime<'_> {
    pub(super) fn compiled_enumerate(&mut self, stack: &mut Vec<Cell<'_>>) -> Result<Value, Fault> {
        let source = pop(stack)?;
        let target = pop(stack)?;
        let cursor = stack.last_mut().ok_or("compiled for-in missing cursor")?;
        let first = matches!(cursor, Cell::Value(Value::Number(Number::Integer(0))));
        // Do not skip evaluating an arbitrary expression or a detached
        // handle. Only the immutable area list can omit the field objects.
        let areas = match &source {
            Cell::Member(base, key, _) if first || matches!(cursor, Cell::Enumerator(Enumeration::Keys(_))) => {
                self.area_source(base, key)?
            }
            _ => None,
        };
        let source = if let Some(schema) = areas {
            if first { *cursor = Cell::Enumerator(Self::area_keys(&schema)); }
            None
        } else {
            let source = source.into_value(self)?;
            if first { *cursor = Cell::Enumerator(self.enumerate(source.clone())?); }
            Some(source)
        };
        let Cell::Enumerator(keys) = cursor else {
            return Err("invalid compiled for-in cursor".into());
        };
        if let Some(key) = keys.next(self, source.as_ref())? {
            target.set(self, key, false)?;
            Ok(Value::Bool(true))
        } else {
            Ok(Value::Bool(false))
        }
    }

    // KS constructors leave both the object and an extra result slot for
    // the discard following 0x30, including inside another call's arguments.
    pub(super) fn compiled_stack_call(&mut self, stack: &mut Vec<Cell<'_>>, count: i32, construct: bool) -> Result<(), Fault> {
        let mut args = Vec::new();
        for _ in 0..count {
            args.push(pop(stack)?.into_value(self)?);
        }
        args.reverse();
        let target = pop(stack)?;
        stack.push(Cell::Value(self.compiled_call(target, args, construct)?));
        if construct { stack.push(Cell::Value(Value::Null)); }
        Ok(())
    }

    pub(super) fn compiled_call(&mut self, target: Cell<'_>, args: Vec<Value>, construct: bool) -> Result<Value, Fault> {
        let label = target.label();
        if construct {
            let mut args = args;
            let count = args.len();
            let name = match &target {
                Cell::Name(n) => (*n).to_owned(),
                // A constructor obtained from a property is already bound
                // to a value. Keep that identity even if its name is hidden.
                _ => {
                    args.push(target.into_value(self)?);
                    format!("\0compiled{count}")
                }
            };
            let arg = |i| Box::new(Expr::Name(format!("\0compiled{i}")));
            let expressions = (0..count).map(|j| *arg(j)).collect();
            self.compiled_expression(
                args,
                Expr::Unary(
                    "new".into(),
                    Box::new(Expr::Call(Box::new(Expr::Name(name)), expressions)),
                ),
            )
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
                Cell::Member(base, key, access) => self.invoked_member(base, key, *access == Access::Indexed)?,
                _ => {
                    let value = target.value(self)?;
                    if Self::invalid_call_value(&value) { return Err(Fault::api(7021, "")); }
                    value
                }
            };
            if matches!(&callable, Value::Function(_)) && receiver.as_ref().is_some_and(Self::implicit_receiver) {
                receiver = None;
            }
            match callable {
                Value::Function(f) => self.invoke(f, args, receiver, label),
                f => self.call_host(f, args, receiver, label),
            }
        }
    }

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
        // A read snapshot fixes the identities and schema across all selects.
        // Consider only calls whose destination is consumed as an array.
        let read_view = crate::db::writer::report::active();
        let mut compound = false;
        let mut handlers: Vec<Handler> = Vec::new();
        let mut with_regions: Vec<(usize, usize, usize)> = Vec::new();
        #[cfg(ks_jit)]
        let mut hot = jit::BackEdges::default();
        #[cfg(ks_jit)]
        let mixed = jit::mixed::enabled() && !self.profile_functions && self.instruction_limit.is_none();
        #[cfg(ks_jit)]
        let loops = mixed && crate::settings::loop_jit_enabled();
        #[cfg(ks_jit)]
        let mut back_edge = None;
        let arg = |i| Box::new(Expr::Name(format!("\0compiled{i}")));
        loop {
            while let Some(&(start, end, depth)) = with_regions.last() {
                if (start..=end).contains(&pc) { break; }
                self.with_objects.truncate(depth);
                with_regions.pop();
            }
            #[cfg(ks_jit)]
            {
                let back = back_edge.take();
                if loops && (back.is_some() || program.instructions.get(pc).is_some_and(|i| i.op == 0x24))
                    // A for-in keeps its live enumerator on the operand stack.
                    // Carry it through native back edges, including nested loops.
                    && !compound && stack.iter().all(|c| matches!(c, Cell::Enumerator(_)))
                    && handlers.is_empty() && self.with_objects.is_empty()
                    && jit::cursor::execute(self, program, entry, &mut pc, back, &mut stack, &mut compound)?
                {
                    continue;
                }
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
                    2 => {
                        #[cfg(ks_jit)]
                        if mixed && !compound && handlers.is_empty() && with_regions.is_empty()
                            && jit::mixed::candidate(program, pc - 1)
                        {
                            use jit::mixed::Exit;
                            match jit::mixed::execute(self, program, &mut pc)? {
                                Exit::InterpretName => {}
                                Exit::Resume => return Ok(None),
                                Exit::Push(value) => {
                                    stack.push(Cell::Value(value));
                                    return Ok(None);
                                }
                            }
                        }
                        stack.push(Cell::Name(&i.text));
                    }
                    3 => push = Some(Value::integer(i.number as i64)),
                    0x3f => push = Some(Value::real(i.real)),
                    0x50 | 0x51 => return Err(Fault::api(600, "Unsupported command")),
                    0x56 => push = Some(Value::integer(i.integer)),
                    4..=8 | 0xc..=0x14 | 0x16..=0x18 | 0x4c..=0x4f => {
                        let b = pop(&mut stack)?.into_value(self)?;
                        let target = pop(&mut stack)?;
                        let a = target.value(self)?;
                        let op = binary_name(i.op)?;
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
                        #[cfg(ks_jit)]
                        if i.op == 0x36 && !compound && handlers.is_empty() && with_regions.is_empty()
                            && program.instructions.get(pc+1).is_some_and(|i| i.op == 0x13)
                        {
                            let key = match stack.last() {
                                Some(Cell::Name(n)) => jit::switch::local(self, n),
                                Some(Cell::Value(v)) => Some(v.clone()),
                                _ => None,
                            };
                            if let Some(target) = key.and_then(|v| jit::switch::bytecode(self, program, pc-1, &v)) {
                                return Ok(Some(Completion::Jump(target)));
                            }
                        }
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
                    0x24 if !compound && stack.is_empty() && handlers.is_empty() && self.with_objects.is_empty() => {
                        if let Some(target) = self.fold_cursor(program, pc - 1) {
                            return Ok(Some(Completion::Jump(target)));
                        }
                    }
                    0x24 | 0x28 | 0x37 => {}
                    0x25 => push = Some(Value::Null),
                    0x26 => push = Some(Value::Bool(i.number != 0)),
                    0x27 => return Ok(Some(Completion::Flow(Flow::Return(pop(&mut stack)?.into_value(self)?)))),
                    0x2a | 0x30 => {
                        if i.op == 0x2a && (2..=32).contains(&i.number)
                            && stack.len() == i.number as usize + 1
                            && !compound && handlers.is_empty()
                            && read_view
                            && matches!(stack.first(),Some(Cell::Name(_)))
                            && program.instructions.get(pc+3).is_some_and(|op| op.op==2 && op.text=="length")
                            && program.instructions.get(pc).is_some_and(|op| op.op==0xb)
                            && self.fold_reference_join(program,pc,&stack)? {
                            stack.clear();
                            stack.push(Cell::Value(Value::Null));
                        } else {
                            self.compiled_stack_call(&mut stack, i.number, i.op == 0x30)?;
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
                        let key = if i.op == 0x31 { self.indexed_key(&base, key)? }
                            else { Self::property_key(&base, key) };
                        stack.push(Cell::Member(base, key, Access::new(i.op == 0x31, invalid_delete)));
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
                            Cell::Member(base, key, access) => {
                                if access == Access::InvalidDelete { return Err(boxed_scalar::mismatch()); }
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
                        let value = pop(&mut stack)?.into_value(self)?;
                        let mut origin = pc - 1;
                        if matches!(value, Value::Null) {
                            if let Some(at) = handlers.iter().rev().find_map(|h| h.caught_origin) { origin = at; }
                        }
                        return Ok(Some(Completion::Throw(self.throw_value(value)?, origin)));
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
                        if !compound && handlers.is_empty() && self.with_objects.is_empty() {
                            self.fold_html_rows(program,pc-1,&mut stack);
                        }
                        push = Some(self.compiled_enumerate(&mut stack)?);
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
                    #[cfg(ks_jit)]
                    let i = if i.op == 2 { &program.instructions[pc - 1] } else { i };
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
                    Completion::Jump(target) | Completion::FinallyJump(target) => {
                        #[cfg(ks_jit)]
                        if target < pc && matches!(i.op, 0x23 | 0x1b)
                            && !compound && stack.is_empty() && with_regions.is_empty()
                            && hot.bytecode(self, program, target, pc)
                        {
                            // The verified region exits directly after this back edge.
                            break;
                        }
                        #[cfg(ks_jit)]
                        if loops && target < pc && matches!(i.op, 0x23 | 0x1b) {
                            back_edge = Some(pc);
                        }
                        pc = target;
                        break;
                    }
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
