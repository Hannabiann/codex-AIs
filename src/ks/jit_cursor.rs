//! Compile the control-flow graph of a hot cursor loop. The native back edge
//! takes us directly to the next row. One call to Rust evaluates the fused
//! object/SQL expressions of a basic block (never a call per bytecode).
use super::super::{
    compiled_runtime::{binary_name, pop, Access, Cell},
    Expr, Fault,
};
use super::{mixed, native, trace, Number, Program, Runtime, Value, HOT, MAX_PLANS, STATS};
use crate::ks::host::Handle;
use cranelift_codegen::ir::{self, condcodes::IntCC, types::I64, AbiParam, InstBuilder, MemFlags};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap},
    panic::{catch_unwind, AssertUnwindSafe},
    rc::Rc,
    sync::{Arc, Weak},
    time::Instant,
};

const LIMIT: usize = 2048;
const BLOCKS: usize = 384;
const SITES: usize = 2048;
#[derive(Default)]
pub(super) struct Counts {
    pub entries: usize,
    pub iterations: usize,
    pub completed: usize,
    pub ticks: usize,
    pub sql: usize,
    pub next: usize,
    pub doc: usize,
    pub blocks: usize,
}
struct Site {
    program: Weak<Program>,
    hits: u8,
    plan: Option<Rc<Plan>>,
}
thread_local! {
    static CACHE:RefCell<HashMap<(usize,usize),Site>>=RefCell::new(HashMap::new());
}
struct Plan {
    first: usize,
    end: usize,
    blocks: Vec<Block>,
    code: native::Native,
}
struct Block {
    start: usize,
    ops: Vec<Op>,
    edge: Edge,
}
// The bytecode indices belong to a single immutable Program. Lower literal
// getter calls and common statement tails once, before traversing the rows.
#[derive(Clone, Copy)]
enum Op {
    Method {
        base: usize,
        after: usize,
        store: Option<bool>,
        literal_sql: bool,
    },
    Goto(usize),
    Dot,
    Binary(&'static str),
    Store(bool),
    Simple(u16),
}
#[derive(Clone, Copy)]
enum Edge {
    Next(usize),
    Jump(usize),
    Test {
        yes: usize,
        no: usize,
        integer: Option<(u16, i64)>,
    },
    Exit,
}
fn jump(p: &Program, pc: usize) -> Option<usize> {
    let i = p.instructions.get(pc)?;
    let offset = if matches!(i.op, 0x3d | 0x3e) {
        if i.offsets.first()? & 0x8000 != 0 {
            return None;
        }
        i.end - 2
    } else {
        i.end
    };
    p.jump((offset as i64 + i.number as i64).try_into().ok()?)
        .ok()
}
fn bounds(p: &Program, start: usize, back: Option<usize>) -> Option<usize> {
    let v = &p.instructions;
    let end = if v.get(start)?.op == 0x24 {
        // kodweb lays out the step of a for loop *before* its body. A
        // continue can jump to it from anywhere. Use the actual exit.
        let cond = (start + 1..(start + 32).min(v.len())).find(|&at| {
            v[at].op == 0x1b
                && v.get(at + 1).is_some_and(|x| x.op == 0x23)
                && jump(p, at).is_some_and(|to| to > at + 1)
        })?;
        jump(p, cond + 1)?
    } else {
        // The local compiler emits a direct conditional exit. An earlier
        // continue need not be the last back edge.
        let back = back?;
        let mut end = back;
        for pc in start..(start + 32).min(back) {
            if v.get(pc)?.op == 0x1a {
                let to = jump(p, pc)?;
                if to >= back
                    && v.get(to.checked_sub(1)?).is_some_and(|i| i.op == 0x23)
                    && jump(p, to - 1) == Some(start)
                {
                    end = to;
                    break;
                }
            }
        }
        end
    };
    if end <= start || end - start > LIMIT || end > v.len() {
        return None;
    }
    v[start..end]
        .windows(2)
        .any(|w| {
            w[0].op == 2
                && w[1].op == 0x2f
                && matches!(
                    w[0].text.as_str(),
                    "next"
                        | "prev"
                        | "Next"
                        | "Attr"
                        | "getObject"
                        | "getInt"
                        | "_getInt"
                        | "getDate"
                        | "_getDate"
                        | "getString"
                        | "_getString"
                        | "prepareStatement"
                        | "executeQuery"
                )
        })
        .then_some(end)
}
fn hot(p: &Arc<Program>, start: usize, back: Option<usize>) -> Option<Rc<Plan>> {
    CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let k = (Arc::as_ptr(p) as usize, start);
        if cache.len() >= SITES && !cache.contains_key(&k) {
            cache.retain(|_, s| s.program.strong_count() != 0 && s.plan.is_some());
        }
        let site = cache.entry(k).or_insert_with(|| Site {
            program: Arc::downgrade(p),
            hits: 0,
            plan: None,
        });
        if site.hits >= HOT {
            return site.plan.clone();
        }
        site.hits += 1;
        if site.hits < HOT {
            return None;
        }
        let end = bounds(p, start, back)?;
        cache.retain(|_, s| s.program.strong_count() != 0);
        if cache.values().filter(|s| s.plan.is_some()).count() >= MAX_PLANS {
            return None;
        }
        let now = Instant::now();
        let plan = catch_unwind(|| compile(p, start, end))
            .ok()
            .flatten()
            .map(Rc::new);
        if trace() {
            STATS.with(|cell| {
                let mut s = cell.borrow_mut();
                s.compiled += usize::from(plan.is_some());
                s.compile_us += now.elapsed().as_micros();
            });
        }
        cache.get_mut(&k)?.plan = plan.clone();
        plan
    })
}
fn compile(p: &Program, first: usize, end: usize) -> Option<Plan> {
    let v = &p.instructions;
    let mut labels = BTreeSet::from([first, end]);
    let mut back = false;
    for pc in first..end {
        match v[pc].op {
            0x1a | 0x1b | 0x23 | 0x3d | 0x3e => {
                let to = jump(p, pc)?;
                back |= to == first;
                if (first..end).contains(&to) {
                    labels.insert(to);
                }
                labels.insert(pc + 1);
            }
            // The VM owns exception regions, scope changes and function
            // bodies. Never enter their middle through a native jump.
            0x32 | 0x33 | 0x3a..=0x3c | 0x55 | 0x5c => return None,
            0x27 | 0x39 => {
                labels.insert(pc);
                labels.insert(pc + 1);
            }
            _ => {}
        }
    }
    if !back || labels.len() > BLOCKS + 1 {
        return None;
    }
    let labels: Vec<_> = labels.into_iter().collect();
    let mut blocks = Vec::new();
    for pair in labels.windows(2) {
        let (start, stop) = (pair[0], pair[1]);
        let last = stop - 1;
        let mut until = last;
        let edge = match v[last].op {
            0x23 | 0x3d | 0x3e => Edge::Jump(jump(p, last)?),
            0x1a | 0x1b => {
                let t = jump(p, last)?;
                let (yes, no) = if v[last].op == 0x1b {
                    (t, stop)
                } else {
                    (stop, t)
                };
                let mut integer = None;
                if last >= start + 2
                    && matches!(v[last - 1].op, 0xc..=0xf | 0x13 | 0x14 | 0x4e | 0x4f)
                {
                    let constant = &v[last - 2];
                    let n = match constant.op {
                        3 => Some(constant.number as i64),
                        0x56 => Some(constant.integer),
                        _ => None,
                    };
                    if let Some(n) = n {
                        integer = Some((v[last - 1].op, n));
                        until -= 2;
                    }
                }
                Edge::Test { yes, no, integer }
            }
            0x27 | 0x39 => Edge::Exit,
            _ => {
                until += 1;
                Edge::Next(stop)
            }
        };
        let mut ops = Vec::new();
        let mut at = start;
        while at < until {
            if let Some((op, next)) = method(p, at, until) {
                ops.push(op);
                at = next;
                continue;
            }
            let n = v[at].op;
            if n == 2 && at + 1 < until && v[at + 1].op == 0x2f {
                ops.push(Op::Dot);
                at += 2;
                continue;
            }
            if matches!(n, 9 | 0x2c) && at + 1 < until && matches!(v[at + 1].op, 0xb | 0x2d) {
                ops.push(Op::Store(n == 0x2c));
                at += 2;
                continue;
            }
            ops.push(match n {
                4..=8 | 0xc..=0x14 | 0x16..=0x18 | 0x4c..=0x4f => Op::Binary(binary_name(n).ok()?),
                2
                | 3
                | 9..=0xb
                | 0x19
                | 0x1c..=0x22
                | 0x24..=0x26
                | 0x2a..=0x31
                | 0x34..=0x36
                | 0x3f
                | 0x40
                | 0x56 => Op::Simple(n),
                _ => return None,
            });
            at += 1;
        }
        blocks.push(Block { start, ops, edge });
    }
    fuse_jumps(&mut blocks);
    let code = emit(&blocks, first, end)?;
    Some(Plan {
        first,
        end,
        blocks,
        code,
    })
}
// A for-step and its single-predecessor continuation can share a callback.
// Only fuse forward edges. Back edges, branch destinations with other
// predecessors and exits still have their own native labels.
fn fuse_jumps(blocks: &mut Vec<Block>) {
    let mut incoming = HashMap::new();
    for block in blocks.iter() {
        let mut add = |to| *incoming.entry(to).or_insert(0usize) += 1;
        match block.edge {
            Edge::Test { yes, no, .. } => {
                add(yes);
                add(no);
            }
            Edge::Next(to) | Edge::Jump(to) => add(to),
            Edge::Exit => {}
        }
    }
    let mut removed = BTreeSet::new();
    for index in (0..blocks.len()).rev() {
        let Edge::Jump(to) = blocks[index].edge else {
            continue;
        };
        if to <= blocks[index].start || incoming[&to] != 1 {
            continue;
        }
        let Ok(next) = blocks.binary_search_by_key(&to, |b| b.start) else {
            continue;
        };
        let (prefix, rest) = blocks.split_at_mut(next);
        let tail = &mut rest[0];
        if matches!(tail.edge, Edge::Exit) {
            continue;
        }
        let b = &mut prefix[index];
        b.ops.push(Op::Goto(to));
        b.ops.append(&mut tail.ops);
        b.edge = tail.edge;
        removed.insert(to);
    }
    blocks.retain(|b| !removed.contains(&b.start));
}
fn method(p: &Program, at: usize, until: usize) -> Option<(Op, usize)> {
    let v = &p.instructions;
    if v[at].op != 2 || at + 3 >= until || v[at + 1].op != 2 {
        return None;
    }
    let base = at + usize::from(v[at + 2].op == 2);
    if base + 3 >= until || v[base + 2].op != 0x2f {
        return None;
    }
    let mut call = base + 3;
    while call < until && call < base + 5 && matches!(v[call].op, 2 | 3 | 0x25 | 0x26 | 0x34 | 0x56)
    {
        call += 1;
    }
    if call >= until || v[call].op != 0x2a || v[call].number != (call - base - 3) as i32 {
        return None;
    }
    let after = call + 1;
    let store = if base != at {
        if after + 1 >= until
            || !matches!(v[after].op, 9 | 0x2c)
            || !matches!(v[after + 1].op, 0xb | 0x2d)
        {
            return None;
        }
        Some(v[after].op == 0x2c)
    } else {
        None
    };
    let literal_sql = matches!(
        v[base + 1].text.as_str(),
        "next"
            | "prev"
            | "getString"
            | "_getString"
            | "getDate"
            | "_getDate"
            | "getInt"
            | "_getInt"
            | "getLongDouble"
            | "_getLongDouble"
            | "getObject"
    ) && !v[base + 3..call].iter().any(|a| a.op == 2);
    Some((
        Op::Method {
            base,
            after,
            store,
            literal_sql,
        },
        after + 2 * usize::from(store.is_some()),
    ))
}

// The only machine-readable data in Context is the first i64. KS references
// stay on the original operand stack across both branches and back edges.
fn emit(blocks: &[Block], first: usize, end: usize) -> Option<native::Native> {
    native::build(|mut b| {
        let entry = b.create_block();
        let err = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let frame = b.block_params(entry)[0];
        let callback = b.block_params(entry)[1];
        let mut sig = ir::Signature::new(b.func.signature.call_conv);
        sig.params.extend([AbiParam::new(I64), AbiParam::new(I64)]);
        sig.returns.push(AbiParam::new(I64));
        let sig = b.import_signature(sig);
        let mut labels = HashMap::new();
        for block in blocks {
            labels.insert(block.start, b.create_block());
        }
        let mut exits = BTreeSet::new();
        for block in blocks {
            let targets = match block.edge {
                Edge::Jump(pc) | Edge::Next(pc) => [pc, pc],
                Edge::Test { yes, no, .. } => [yes, no],
                Edge::Exit => continue,
            };
            for to in targets {
                if !(first..end).contains(&to) && exits.insert(to) {
                    labels.insert(to, b.create_block());
                }
            }
        }
        b.ins().jump(labels[&first], &[]);
        for (index, block) in blocks.iter().enumerate() {
            b.switch_to_block(labels[&block.start]);
            if matches!(block.edge, Edge::Exit) {
                let ret = b.ins().iconst(I64, block.start as i64 + 1);
                b.ins().return_(&[ret]);
                continue;
            }
            let at = b.ins().iconst(I64, index as i64);
            let inst = b.ins().call_indirect(sig, callback, &[frame, at]);
            let status = b.inst_results(inst)[0];
            match block.edge {
                Edge::Jump(target) | Edge::Next(target) => {
                    b.ins().brif(status, labels[&target], &[], err, &[]);
                }
                Edge::Test { yes, no, integer } => {
                    let branch = b.create_block();
                    b.ins().brif(status, branch, &[], err, &[]);
                    b.switch_to_block(branch);
                    let mut truth = b.ins().icmp_imm(IntCC::Equal, status, TRUE);
                    if let Some((op, k)) = integer {
                        let cc = match op {
                            0xc => IntCC::SignedLessThan,
                            0xd => IntCC::SignedGreaterThan,
                            0xe => IntCC::SignedLessThanOrEqual,
                            0xf => IntCC::SignedGreaterThanOrEqual,
                            0x13 | 0x4e => IntCC::Equal,
                            0x14 | 0x4f => IntCC::NotEqual,
                            _ => return None,
                        };
                        let value = b.ins().load(I64, MemFlags::new(), frame, 0);
                        let cmp = b.ins().icmp_imm(cc, value, k);
                        let raw = b.ins().icmp_imm(IntCC::Equal, status, INTEGER);
                        truth = b.ins().select(raw, cmp, truth);
                    }
                    b.ins().brif(truth, labels[&yes], &[], labels[&no], &[]);
                }
                Edge::Exit => unreachable!(),
            }
        }
        for pc in exits {
            b.switch_to_block(labels[&pc]);
            let result = b.ins().iconst(I64, pc as i64 + 1);
            b.ins().return_(&[result]);
        }
        b.switch_to_block(err);
        let zero = b.ins().iconst(I64, 0);
        b.ins().return_(&[zero]);
        b.seal_all_blocks();
        b.finalize();
        Some(())
    })
}
const FALSE: i64 = 1;
const TRUE: i64 = 2;
const INTEGER: i64 = 3;
#[repr(C)]
struct Context<'a, 'p, 'r> {
    word: i64,
    rt: &'a mut Runtime<'r>,
    program: &'p Program,
    stack: &'a mut Vec<Cell<'p>>,
    compound: bool,
    pc: usize,
    fault: Option<Fault>,
    panic: Option<Box<dyn std::any::Any + Send>>,
    tick_error: bool,
    blocks: &'a [Block],
    counts: Counts,
}
unsafe extern "C" fn visit(frame: *mut Context<'_, '_, '_>, index: i64) -> i64 {
    // SAFETY: the entry point exclusively borrows this live context for
    // the duration of a call. No unwind can cross the generated frame.
    let ctx = unsafe { &mut *frame };
    match catch_unwind(AssertUnwindSafe(|| ctx.run(index as usize))) {
        Ok(Ok(status)) => status,
        Ok(Err(f)) => {
            ctx.fault = Some(f);
            0
        }
        Err(panic) => {
            ctx.panic = Some(panic);
            0
        }
    }
}
impl<'p> Context<'_, 'p, '_> {
    #[inline]
    fn charge(&mut self, n: usize) -> Result<(), Fault> {
        // Do not attribute steps in a nested KS function to the caller.
        self.counts.ticks += n;
        if (self.rt.steps & 255) + n >= 256 {
            for _ in 0..n {
                self.pc += 1;
                if let Err(f) = self.rt.tick() {
                    self.tick_error = true;
                    return Err(f);
                }
            }
        } else {
            self.rt.steps += n;
            self.pc += n;
        }
        Ok(())
    }
    fn binary(&mut self, op: &str, y: Value) -> Result<Value, Fault> {
        let target = pop(self.stack)?;
        let x = target.value(self.rt)?;
        let result = self.rt.binary_values(op, x, y)?;
        if self.compound {
            target.set(self.rt, result.clone(), false)?;
            self.compound = false;
        }
        Ok(result)
    }
    fn run(&mut self, index: usize) -> Result<i64, Fault> {
        let block = &self.blocks[index];
        self.pc = block.start;
        self.counts.blocks += 1;
        self.counts.iterations += usize::from(index == 0);
        let v = &self.program.instructions;
        for &op in &block.ops {
            let at = self.pc;
            let value = match op {
                Op::Goto(target) => {
                    self.charge(1)?;
                    self.pc = target;
                    continue;
                }
                Op::Method {
                    base,
                    after,
                    store,
                    literal_sql,
                } => {
                    self.charge(base + 3 - at)?;
                    let object = self.rt.get(&v[base].text)?;
                    let key = v[base + 1].text.as_str();
                    let args = &v[base + 3..after - 1];
                    let result = if let Value::Host(host @ Handle::Rows(_)) = &object {
                        if literal_sql {
                            self.charge(after - self.pc)?;
                            if self.rt.classes.member(&object, key)?.is_none() {
                                self.counts.sql += 1;
                                self.counts.next += usize::from(key == "next");
                                mixed::sql_call(self.rt, host, key, args)?
                            } else {
                                let values = mixed::arguments(self.rt, args)?;
                                self.rt.compiled_call(
                                    Cell::Member(object, key.into(), Access::Named),
                                    values,
                                    false,
                                )?
                            }
                        } else {
                            self.call(object, key, after, args)?
                        }
                    } else {
                        self.call(object, key, after, args)?
                    };
                    if let Some(declare) = store {
                        self.charge(1)?;
                        Cell::Name(&v[at].text).set(self.rt, result, declare)?;
                        self.charge(1)?;
                        continue;
                    }
                    result
                }
                Op::Dot => {
                    self.charge(2)?;
                    let object = pop(self.stack)?.into_value(self.rt)?;
                    let key = Value::String(v[at].text.clone().into());
                    let delete = Runtime::invalid_array_delete(&object, &key);
                    let key = Runtime::property_key(&object, key);
                    self.stack.push(Cell::Member(object, key, Access::new(false, delete)));
                    continue;
                }
                Op::Binary(op) => {
                    self.charge(1)?;
                    let y = pop(self.stack)?.into_value(self.rt)?;
                    self.binary(op, y)?
                }
                Op::Store(declare) => {
                    self.charge(1)?;
                    let x = pop(self.stack)?.into_value(self.rt)?;
                    pop(self.stack)?.set(self.rt, x, declare)?;
                    self.charge(1)?;
                    continue;
                }
                Op::Simple(op) => {
                    self.charge(1)?;
                    let i = &v[at];
                    match op {
                        2 => {
                            self.stack.push(Cell::Name(&i.text));
                            continue;
                        }
                        3 => Value::integer(i.number as i64),
                        0x56 => Value::integer(i.integer),
                        0x3f => Value::real(i.real),
                        0x34 => Value::String(i.text.clone().into()),
                        0x25 => Value::Null,
                        0x26 => Value::Bool(i.number != 0),
                        0x24 => continue,
                        9 | 0x2c => {
                            let value = pop(self.stack)?.into_value(self.rt)?;
                            pop(self.stack)?.set(self.rt, value.clone(), op == 0x2c)?;
                            value
                        }
                        0xa => {
                            self.compound = true;
                            continue;
                        }
                        0xb => {
                            pop(self.stack)?;
                            continue;
                        }
                        0x19 | 0x36 => {
                            let x = self
                                .stack
                                .last()
                                .cloned()
                                .ok_or("compiled KS duplicate on empty stack")?;
                            self.stack.push(x);
                            continue;
                        }
                        0x1d => Value::Bool(!pop(self.stack)?.into_value(self.rt)?.truth()),
                        0x1c | 0x1e | 0x40 => {
                            let x = pop(self.stack)?.into_value(self.rt)?;
                            let name = match op {
                                0x1c => "-",
                                0x1e => "~",
                                _ => "typeof",
                            };
                            self.rt.compiled_expression(
                                vec![x],
                                Expr::Unary(
                                    name.into(),
                                    Box::new(Expr::Name("\0compiled0".into())),
                                ),
                            )?
                        }
                        0x1f..=0x22 => {
                            let target = pop(self.stack)?;
                            let old = target.value(self.rt)?;
                            if matches!(old, Value::Null) {
                                return Err(Fault::api(7002, "Increment requires a numeric value"));
                            }
                            let add = if matches!(op, 0x1f | 0x21) { 1 } else { -1 };
                            let new =
                                self.rt
                                    .binary_values("+", old.clone(), Value::integer(add))?;
                            target.set(self.rt, new.clone(), false)?;
                            if op == 0x21 {
                                old
                            } else {
                                new
                            }
                        }
                        0x2a | 0x30 => {
                            self.rt
                                .compiled_stack_call(self.stack, i.number, op == 0x30)?;
                            continue;
                        }
                        0x2b => {
                            let b = pop(self.stack)?;
                            let a = pop(self.stack)?;
                            self.stack.push(b);
                            self.stack.push(a);
                            continue;
                        }
                        0x2d => {
                            if let Cell::Name(n) = pop(self.stack)? {
                                if !self.rt.scopes.last().unwrap().borrow().contains_key(n) {
                                    self.rt.declare(n.to_owned(), Value::Null);
                                }
                            }
                            continue;
                        }
                        0x2e => self.rt.get("this")?,
                        0x2f | 0x31 => {
                            let key = pop(self.stack)?;
                            let key = if op == 0x2f {
                                Value::String(key.label().into())
                            } else {
                                key.value(self.rt)?
                            };
                            let object = pop(self.stack)?.into_value(self.rt)?;
                            let delete = Runtime::invalid_array_delete(&object, &key);
                            let key = if op == 0x31 { self.rt.indexed_key(&object,key)? }
                                else { Runtime::property_key(&object, key) };
                            self.stack.push(Cell::Member(object, key, Access::new(op == 0x31, delete)));
                            continue;
                        }
                        0x35 => self.rt.compiled_enumerate(self.stack)?,
                        _ => unreachable!(),
                    }
                }
            };
            self.stack.push(Cell::Value(value));
        }

        match block.edge {
            Edge::Jump(_) => {
                self.charge(1)?;
                Ok(TRUE)
            }
            Edge::Next(_) => Ok(TRUE),
            Edge::Test { integer, .. } => {
                let truth = if let Some((op, k)) = integer {
                    self.charge(2)?;
                    let x = pop(self.stack)?;
                    let a = x.value(self.rt)?;
                    if let Value::Number(Number::Integer(n)) = &a {
                        if !self.compound {
                            self.word = *n;
                            self.charge(1)?;
                            return Ok(INTEGER);
                        }
                    }
                    let value = self
                        .rt
                        .binary_values(binary_name(op)?, a, Value::integer(k))?;
                    if self.compound {
                        x.set(self.rt, value.clone(), false)?;
                        self.compound = false;
                    }
                    self.charge(1)?;
                    value.truth()
                } else {
                    self.charge(1)?;
                    pop(self.stack)?.into_value(self.rt)?.truth()
                };
                Ok(if truth { TRUE } else { FALSE })
            }
            Edge::Exit => unreachable!(),
        }
    }
    fn call(
        &mut self,
        object: Value,
        key: &str,
        after: usize,
        args: &[crate::ks::compiled::Instruction],
    ) -> Result<Value, Fault> {
        let key = Runtime::property_key(&object, Value::String(key.to_owned().into()));
        self.charge(after - self.pc)?;
        let values = mixed::arguments(self.rt, args)?;
        if matches!(
            &object,
            Value::Document(..) | Value::EditDocument(_) | Value::TempDocument(_)
        ) && matches!(key.as_str(), "Attr" | "Next")
        {
            self.counts.doc += 1;
        }
        self.rt
            .compiled_call(Cell::Member(object, key, Access::Named), values, false)
    }
}
pub(in crate::ks::runtime) fn execute<'p>(
    rt: &mut Runtime<'_>,
    program: &'p Arc<Program>,
    entry: usize,
    pc: &mut usize,
    back: Option<usize>,
    stack: &mut Vec<Cell<'p>>,
    compound: &mut bool,
) -> Result<bool, Fault> {
    let Some(plan) = hot(program, *pc, back) else {
        return Ok(false);
    };
    let mut ctx = Context {
        word: 0,
        rt,
        program,
        stack,
        compound: false,
        pc: plan.first,
        fault: None,
        panic: None,
        tick_error: false,
        blocks: &plan.blocks,
        counts: Counts::default(),
    };
    // SAFETY: this Rc pins both the graph and its code during nested calls.
    // Only the private callback is passed. No KS value can be used as code.
    let result = unsafe {
        plan.code.run(
            std::ptr::from_mut(&mut ctx).cast(),
            visit as *const () as i64,
        )
    };
    if let Some(payload) = ctx.panic {
        std::panic::resume_unwind(payload);
    }
    if trace() {
        STATS.with(|cell| {
            let mut s = cell.borrow_mut();
            let c = &mut s.cursor;
            c.entries += 1;
            c.completed += usize::from(result > 0 && result as usize - 1 == plan.end);
            c.iterations += ctx.counts.iterations.saturating_sub(1);
            c.blocks += ctx.counts.blocks;
            c.ticks += ctx.counts.ticks;
            c.sql += ctx.counts.sql;
            c.next += ctx.counts.next;
            c.doc += ctx.counts.doc;
        });
    }
    if let Some(fault) = ctx.fault {
        if ctx.tick_error {
            return Err(fault);
        }
        let at = ctx.pc - 1;
        if let Fault::Host(e) = fault {
            ctx.rt.diagnostic_bytecode(program, at, entry);
            let i = &program.instructions[at];
            return Err(Fault::Host(format!(
                "bytecode {:#x} (opcode {:#x}): {e}",
                i.at, i.op
            )));
        }
        if matches!(fault, Fault::Script(_)) && ctx.rt.diagnostic_needed(&fault) {
            ctx.rt.diagnostic_bytecode(program, at, entry);
        }
        return Err(fault);
    }
    *compound = ctx.compound;
    *pc = result as usize - 1;
    Ok(true)
}
