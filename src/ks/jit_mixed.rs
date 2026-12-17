//! Hot straight-line paths through the KS stack machine. One host boundary per
//! *access*, not per bytecode. Native code drives the reads, tests, branches and
//! side exits. No reference into an object, cursor or stack survives an access.
use super::super::Fault;
use super::{native, switch, trace, Number, Program, Runtime, Value, HOT, MAX_PLANS, STATS};
use crate::ks::{
    compiled::Instruction,
    host::{Arg, Handle},
};
use cranelift_codegen::ir::{self, condcodes::IntCC, types::I64, AbiParam, InstBuilder, MemFlags};
use std::{
    cell::RefCell,
    collections::HashMap,
    panic::{catch_unwind, AssertUnwindSafe},
    rc::Rc,
    sync::{Arc, Weak},
    time::Instant,
};

const MAX_SITES: usize = 8192;
const MAX_ACCESSES: usize = 12;

pub(in crate::ks::runtime) fn enabled() -> bool {
    crate::settings::mixed_jit_enabled()
}

#[inline]
pub(in crate::ks::runtime) fn candidate(p: &Program, start: usize) -> bool {
    matches!(p.instructions.get(start+1..start+3),Some([key,op]) if key.op==2 &&
        (op.op==0x2f || (op.op==2 && p.instructions.get(start+3).is_some_and(|x| x.op==0x2f))))
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Test {
    Truth,
    Present,
    Integer(u16, i64),
    Text(u16, i64),
    Other(u16),
}
#[derive(Clone, Copy)]
enum End {
    Assign(bool),
    Discard,
    Push,
    Branch {
        test: Test,
        when: bool,
        target: usize,
    },
}
#[derive(Clone, Copy)]
struct Access {
    start: usize,
    base: usize,
    // Exclusive upper bound of a call, or the end of the property reference.
    after: usize,
    end: usize,
    finish: End,
}
impl Access {
    fn parse(p: &Program, start: usize) -> Option<Self> {
        let v = &p.instructions;
        if v.get(start)?.op != 2 || !candidate(p, start) {
            return None;
        }
        let base = start + usize::from(v[start + 2].op == 2);
        // Only ordinary dot identifiers. Numeric, empty and computed keys have
        // array / Arguments conversion rules and stay in the interpreter.
        let key = &v[base + 1].text;
        if !key.starts_with(|c: char| c == '_' || c.is_alphabetic()) {
            return None;
        }
        let mut after = base + 3;
        for argc in 0..=2 {
            let ins = v.get(after + argc)?;
            if ins.op == 0x2a && ins.number == argc as i32 {
                if !matches!(
                    key.as_str(),
                    "next"
                        | "prev"
                        | "prepareStatement"
                        | "executeQuery"
                        | "execute"
                        | "getResultSet"
                        | "getString"
                        | "_getString"
                        | "getInt"
                        | "_getInt"
                        | "getDate"
                        | "_getDate"
                        | "getObject"
                        | "getLongDouble"
                        | "_getLongDouble"
                        | "Attr"
                        | "Next"
                ) {
                    return None;
                }
                after += argc + 1;
                break;
            }
            if !matches!(ins.op, 2 | 3 | 0x25 | 0x26 | 0x34 | 0x56) {
                break;
            }
        }
        let call = after != base + 3;
        let mut end = after;
        let op = v.get(end)?.op;
        let finish = if base != start {
            if !matches!(op, 9 | 0x2c) || !matches!(v.get(end + 1)?.op, 0xb | 0x2d) {
                return None;
            }
            end += 2;
            End::Assign(op == 0x2c)
        } else if call && matches!(op, 0xb | 0x2d) {
            end += 1;
            End::Discard
        } else if let Some((at, test, invert)) = branch(v, after) {
            let jump = &v[at];
            let target = p
                .jump((jump.end as i64 + jump.number as i64) as usize)
                .ok()?;
            end = at + 1;
            End::Branch {
                test,
                when: (jump.op == 0x1b) ^ invert,
                target,
            }
        } else if call {
            // A standalone reference is lazy; only a call has a materialized
            // result that can safely be placed on the interpreter stack.
            End::Push
        } else {
            return None;
        };
        Some(Self {
            start,
            base,
            after,
            end,
            finish,
        })
    }
    fn is_call(&self) -> bool {
        self.after != self.base + 3
    }
    fn branch(&self) -> Option<(Test, bool)> {
        if let End::Branch { test, when, .. } = self.finish {
            Some((test, when))
        } else {
            None
        }
    }
}
fn branch(v: &[Instruction], after: usize) -> Option<(usize, Test, bool)> {
    let literal = v.get(after)?;
    let (at, test) = if matches!(literal.op, 3 | 0x56 | 0x34 | 0x25 | 0x26) {
        let op = v.get(after + 1)?.op;
        if !matches!(op, 0xc..=0xf | 0x13 | 0x14 | 0x4e | 0x4f) {
            return None;
        }
        let test = match literal.op {
            0x25 if matches!(op, 0x13 | 0x14 | 0x4e | 0x4f) => Test::Present,
            3 => Test::Integer(op, literal.number as i64),
            0x56 => Test::Integer(op, literal.integer),
            0x34 if matches!(op, 0x13 | 0x14) => {
                switch::packed(&literal.text).map_or(Test::Other(op), |n| Test::Text(op, n))
            }
            _ => Test::Other(op),
        };
        (after + 2, test)
    } else {
        (after, Test::Truth)
    };
    let invert = v.get(at)?.op == 0x1d;
    let at = at + usize::from(invert);
    // Both equality operators treat a present field (even one with an
    // empty annotation) as distinct from null. Do not use truthiness here.
    let negated = invert ^ (test == Test::Present && matches!(v[after + 1].op, 0x13 | 0x4e));
    matches!(v.get(at)?.op, 0x1a | 0x1b).then_some((at, test, negated))
}

struct Block {
    ops: Vec<Access>,
    code: Rc<native::Native>,
}
struct Site {
    program: Weak<Program>,
    visits: u8,
    block: Option<Rc<Block>>,
}
// A Weak pins the allocation identity, not the bytecode. No names, offsets,
// cursors, or references to a previous request are embedded in machine code.
type Shape = Vec<Option<(Test, bool)>>;
type Code = HashMap<Shape, Option<Rc<native::Native>>>;
thread_local! {
    static SITES: RefCell<HashMap<(usize,usize), Site>>=RefCell::new(HashMap::new());
    static CODE: RefCell<Code>=RefCell::new(HashMap::new());
}
fn hot(p: &Arc<Program>, start: usize) -> Option<Rc<Block>> {
    SITES.with(|s| {
        let mut sites = s.borrow_mut();
        let k = (Arc::as_ptr(p) as usize, start);
        if sites.len() >= MAX_SITES && !sites.contains_key(&k) {
            // Amortize cleanup even if the worker has thousands of live
            // programs. A full table must not scan 8192 entries per miss.
            sites.retain(|_, s| s.program.strong_count() != 0 && s.block.is_some());
            if sites.len() > MAX_SITES * 3 / 4 {
                sites.clear();
            }
        }
        let site = sites.entry(k).or_insert_with(|| Site {
            program: Arc::downgrade(p),
            visits: 0,
            block: None,
        });
        if site.visits < HOT {
            site.visits += 1;
            if site.visits == HOT {
                site.block = compile(p, start).map(Rc::new);
            }
        }
        site.block.clone()
    })
}
fn compile(p: &Program, mut pc: usize) -> Option<Block> {
    let mut ops = Vec::new();
    while ops.len() < MAX_ACCESSES {
        let Some(access) = Access::parse(p, pc) else {
            break;
        };
        pc = access.end;
        ops.push(access);
        if matches!(access.finish, End::Push) {
            break;
        }
    }
    if ops.is_empty() {
        return None;
    }
    let shape: Shape = ops.iter().map(Access::branch).collect();
    let code = CODE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= MAX_PLANS && !c.contains_key(&shape) {
            return None;
        }
        c.entry(shape)
            .or_insert_with_key(|shape| {
                let start = Instant::now();
                let code = catch_unwind(|| emit(shape)).ok().flatten();
                if trace() {
                    STATS.with(|s| {
                        let mut s = s.borrow_mut();
                        s.compiled += usize::from(code.is_some());
                        s.compile_us += start.elapsed().as_micros();
                    });
                }
                code.map(Rc::new)
            })
            .clone()
    })?;
    Some(Block { ops, code })
}

// ABI: access(ctx,index) -> STOP, READY (native operand) or TESTED (KS
// comparison already needed dynamic coercion). A taken jump returns index+1;
// zero returns at the last committed boundary. No jump address comes from KS.
const STOP: i64 = 0;
const READY: i64 = 1;
const TESTED: i64 = 2;
fn emit(shape: &Shape) -> Option<native::Native> {
    native::build(|mut b| {
        let entry = b.create_block();
        let done = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let frame = b.block_params(entry)[0];
        let callback = b.block_params(entry)[1];
        let mut sig = ir::Signature::new(b.func.signature.call_conv);
        sig.params.extend([AbiParam::new(I64), AbiParam::new(I64)]);
        sig.returns.push(AbiParam::new(I64));
        let sig = b.import_signature(sig);
        for (i, test) in shape.iter().enumerate() {
            let at = b.ins().iconst(I64, i as i64);
            let call = b.ins().call_indirect(sig, callback, &[frame, at]);
            let status = b.inst_results(call)[0];
            let ok = b.create_block();
            b.ins().brif(status, ok, &[], done, &[]);
            b.switch_to_block(ok);
            if let Some((test, when)) = test {
                // word is the sole exposed field. It may change on every call.
                let word = b.ins().load(I64, MemFlags::new(), frame, 0);
                let truth = b.ins().icmp_imm(IntCC::NotEqual, word, 0);
                let truth = match *test {
                    Test::Integer(op, k) | Test::Text(op, k) => {
                        let cc = match op {
                            0xc => IntCC::SignedLessThan,
                            0xd => IntCC::SignedGreaterThan,
                            0xe => IntCC::SignedLessThanOrEqual,
                            0xf => IntCC::SignedGreaterThanOrEqual,
                            0x13 | 0x4e => IntCC::Equal,
                            0x14 | 0x4f => IntCC::NotEqual,
                            _ => return None,
                        };
                        let cmp = b.ins().icmp_imm(cc, word, k);
                        let raw = b.ins().icmp_imm(IntCC::Equal, status, READY);
                        b.ins().select(raw, cmp, truth)
                    }
                    _ => truth,
                };
                let exit = b.create_block();
                let next = b.create_block();
                let (yes, no) = if *when { (exit, next) } else { (next, exit) };
                b.ins().brif(truth, yes, &[], no, &[]);
                b.switch_to_block(exit);
                let index = b.ins().iconst(I64, i as i64 + 1);
                b.ins().return_(&[index]);
                b.switch_to_block(next);
            }
        }
        b.ins().jump(done, &[]);
        b.switch_to_block(done);
        let zero = b.ins().iconst(I64, 0);
        b.ins().return_(&[zero]);
        b.seal_all_blocks();
        b.finalize();
        Some(())
    })
}

#[repr(C)]
struct Context<'a, 'r> {
    word: i64,
    rt: &'a mut Runtime<'r>,
    program: &'a Program,
    ops: &'a [Access],
    pc: usize,
    value: Option<Value>,
    error: Option<Fault>,
    panic: Option<Box<dyn std::any::Any + Send>>,
    counts: Counts,
}
#[derive(Default)]
struct Counts {
    sql: usize,
    next: usize,
    properties: usize,
    documents: usize,
    branches: usize,
    ticks: usize,
}

// No panic may unwind through a Cranelift frame. The first fault or failed
// guard ends the native path immediately, even after a successful cursor move.
unsafe extern "C" fn access(frame: *mut Context<'_, '_>, index: i64) -> i64 {
    // SAFETY: the emitter only forwards the live, exclusively borrowed
    // context from execute(). It does not retain or dereference Rust pointers.
    let ctx = unsafe { &mut *frame };
    match catch_unwind(AssertUnwindSafe(|| ctx.step(index as usize))) {
        Ok(Ok(status)) => status,
        Ok(Err(f)) => {
            ctx.error = Some(f);
            STOP
        }
        Err(e) => {
            ctx.panic = Some(e);
            STOP
        }
    }
}
fn argument(rt: &Runtime<'_>, i: &Instruction) -> Result<Value, Fault> {
    Ok(match i.op {
        2 => rt.get(&i.text)?,
        3 => Value::integer(i.number as i64),
        0x56 => Value::integer(i.integer),
        0x25 => Value::Null,
        0x26 => Value::Bool(i.number != 0),
        0x34 => Value::String(i.text.clone().into()),
        _ => unreachable!(),
    })
}
pub(super) fn arguments(rt: &Runtime<'_>, args: &[Instruction]) -> Result<Vec<Value>, Fault> {
    // Names on the operand stack resolve in pop order.
    let mut values = args
        .iter()
        .rev()
        .map(|i| argument(rt, i))
        .collect::<Result<Vec<_>, _>>()?;
    values.reverse();
    Ok(values)
}

pub(super) fn sql_call(
    rt: &mut Runtime<'_>,
    host: &Handle,
    key: &str,
    args: &[Instruction],
) -> Result<Value, Fault> {
    // Only simple result getters can bypass typed argument dispatch. In
    // particular a Statement and a PreparedStatment consume different slots.
    if !matches!(host, Handle::Rows(_)) || !crate::ks::host::row_getter(key) {
        return rt.call_host(
            Value::HostMethod(host.clone(), key.into()), arguments(rt, args)?,
            Some(Value::Host(host.clone())), key.into(),
        );
    }
    // Literal column names live in immutable bytecode. The usual conversion
    // from a mutable KS string would allocate and copy them twice per getter.
    let arg;
    let borrowed: &[Arg<'_>] = match args {
        [] => &[],
        [i] if matches!(i.op, 3 | 0x56 | 0x34 | 0x25) => {
            arg = match i.op {
                3 => Arg::Number(i.number as f64),
                0x56 => Arg::Number(i.integer as f64),
                0x34 => Arg::String(&i.text),
                _ => Arg::Null,
            };
            std::slice::from_ref(&arg)
        }
        _ => {
            return rt.call_host(
                Value::HostMethod(host.clone(), key.into()),
                arguments(rt, args)?,
                Some(Value::Host(host.clone())),
                key.into(),
            )
        }
    };
    let result = (|| {
        rt.import_sql_scope(host)?;
        rt.sql_call(host, key, borrowed)
    })();
    if let Err(f) = &result {
        rt.diagnostic_native(key, &arguments(rt, args)?, f);
    }
    result
}

impl Context<'_, '_> {
    fn advance(&mut self, pc: usize) {
        self.rt.steps += pc - self.pc;
        self.pc = pc;
    }
    fn step(&mut self, index: usize) -> Result<i64, Fault> {
        let a = self.ops[index];
        // The dispatch loop has already charged the first Name. Do not elide
        // a cancellation checkpoint or attempt to replay any completed access.
        let first = usize::from(index == 0);
        if (self.rt.steps & 255) + (a.end - a.start - first) >= 256 {
            return Ok(STOP);
        }
        let v = &self.program.instructions;
        let key = v[a.base + 1].text.as_str();
        let Some(base) = switch::local(self.rt, &v[a.base].text) else {
            return Ok(STOP);
        };
        let value = if a.is_call() {
            let args = &v[a.base + 3..a.after - 1];
            match &base {
                Value::Host(
                    host @ (Handle::Rows(_) | Handle::Statement(_) | Handle::Connection(_)),
                ) => {
                    // A nonlocal argument could trigger shared-state refresh
                    // before method lookup. Keep its original evaluation order.
                    if args
                        .iter()
                        .any(|i| i.op == 2 && switch::local(self.rt, &i.text).is_none())
                    {
                        return Ok(STOP);
                    }
                    match self.rt.classes.member(&base, key) {
                        Ok(None) => {}
                        Ok(Some(_)) => return Ok(STOP),
                        Err(f) => {
                            self.advance(a.after);
                            return Err(f);
                        }
                    }
                    self.advance(a.after);
                    self.counts.sql += 1;
                    self.counts.next += usize::from(key == "next");
                    sql_call(self.rt, host, key, args)?
                }
                Value::Document(..) | Value::EditDocument(_) | Value::TempDocument(_)
                    if matches!(key, "Attr" | "Next") =>
                {
                    self.advance(a.after);
                    self.counts.documents += 1;
                    let values = arguments(self.rt, args)?;
                    let method = self.rt.member_for_call(base.clone(), key.into())?;
                    self.rt.call_host(method, values, Some(base), key.into())?
                }
                _ => return Ok(STOP),
            }
        } else {
            if !matches!(
                base,
                Value::Object(_)
                    | Value::Array(_)
                    | Value::ReadOnlyObject(_)
                    | Value::Definition(_)
                    | Value::Document(..)
                    | Value::StoredField(_)
                    | Value::WritableField(_)
                    | Value::String(_)
            ) {
                return Ok(STOP);
            }
            // Lazy member reads happen at the consumer, not at the dot.
            let cmp = matches!(a.finish,End::Branch{test,..} if test!=Test::Truth);
            self.advance(a.after + if cmp { 2 } else { 1 });
            self.counts.properties += 1;
            self.rt.member(base, key.into())?
        };
        let mut status = READY;
        match a.finish {
            End::Assign(declare) => {
                self.advance(a.after + 1);
                let name = &v[a.start].text;
                if declare {
                    self.rt.declare(name.clone(), value);
                } else {
                    self.rt.set(name, value)?;
                }
            }
            End::Discard => {}
            End::Push => self.value = Some(value),
            End::Branch { test, .. } => {
                self.counts.branches += 1;
                let direct = match (test, &value) {
                    (Test::Truth, _) => Some(i64::from(value.truth())),
                    (Test::Present, _) => Some(i64::from(!matches!(value, Value::Null))),
                    (Test::Integer(..), Value::Number(Number::Integer(n))) => Some(*n),
                    (Test::Text(..), Value::String(s)) => switch::packed(&s.borrow()),
                    _ => None,
                };
                if let Some(word) = direct {
                    self.word = word;
                } else {
                    self.advance(a.after + 2);
                    let op = match v[a.after + 1].op {
                        0xc => "<",
                        0xd => ">",
                        0xe => "<=",
                        0xf => ">=",
                        0x13 => "==",
                        0x14 => "!=",
                        0x4e => "===",
                        0x4f => "!==",
                        _ => unreachable!(),
                    };
                    let literal = argument(self.rt, &v[a.after])?;
                    self.word = i64::from(self.rt.binary_values(op, value, literal)?.truth());
                    status = TESTED;
                }
            }
        }
        self.advance(a.end);
        self.counts.ticks += a.end - a.start;
        Ok(status)
    }
}

pub(in crate::ks::runtime) enum Exit {
    InterpretName,
    Resume,
    Push(Value),
}

#[inline(never)]
pub(in crate::ks::runtime) fn execute(
    rt: &mut Runtime<'_>,
    p: &Arc<Program>,
    pc: &mut usize,
) -> Result<Exit, Fault> {
    if !rt.with_objects.is_empty() {
        return Ok(Exit::InterpretName);
    }
    let Some(block) = hot(p, *pc - 1) else {
        return Ok(Exit::InterpretName);
    };
    let mut ctx = Context {
        word: 0,
        rt,
        program: p,
        ops: &block.ops,
        pc: *pc,
        value: None,
        error: None,
        panic: None,
        counts: Counts::default(),
    };
    // SAFETY: the Rc pins the exact native shape. Each call receives only this
    // stack context and the address of access (both opaque to KS). The ABI is
    // restricted to 64-bit targets. Only the leading repr(C) i64 is loaded.
    let index = unsafe {
        block.code.run(
            std::ptr::from_mut(&mut ctx).cast(),
            access as *const () as i64,
        )
    };
    if let Some(payload) = ctx.panic {
        std::panic::resume_unwind(payload);
    }
    if trace() {
        STATS.with(|s| {
            let mut s = s.borrow_mut();
            s.blocks += 1;
            s.sql += ctx.counts.sql;
            s.next += ctx.counts.next;
            s.properties += ctx.counts.properties;
            s.documents += ctx.counts.documents;
            s.branches += ctx.counts.branches;
            s.mixed_ticks += ctx.counts.ticks;
            s.exits += usize::from(index == 0 && ctx.pc != block.ops.last().unwrap().end);
        })
    }
    if let Some(error) = ctx.error {
        *pc = ctx.pc;
        return Err(error);
    }
    if ctx.pc == *pc {
        return Ok(Exit::InterpretName);
    }
    *pc = if index == 0 {
        ctx.pc
    } else {
        let End::Branch { target, .. } = block.ops[index as usize - 1].finish else {
            unreachable!()
        };
        target
    };
    Ok(ctx.value.map_or(Exit::Resume, Exit::Push))
}
