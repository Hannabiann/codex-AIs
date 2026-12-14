//! The numeric loop accesses only its private frame and dense integer snapshots.
//! The mixed emitter uses a separate opaque context and a fixed callback ABI.
use super::plan::{Op, Plan};
use super::Slot;
use cranelift_codegen::{
    ir::{self, condcodes::IntCC, types, AbiParam, InstBuilder, MemFlags},
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};

type Entry = unsafe extern "C" fn(*mut Slot, i64) -> i64;
struct ExecutableMemory(Option<JITModule>);
impl Drop for ExecutableMemory {
    fn drop(&mut self) {
        if let Some(module) = self.0.take() {
            // SAFETY: private thread-local module, dropped after the last Rc
            // and only outside generated code. Each caller pins its own Rc.
            unsafe { module.free_memory() }
        }
    }
}
pub(super) struct Native {
    entry: Entry,
    _memory: ExecutableMemory,
}
impl Native {
    /// Caller must supply the exact two arguments expected by its emitter.
    pub(super) unsafe fn run(&self, frame: *mut Slot, fuel: i64) -> i64 {
        unsafe { (self.entry)(frame, fuel) }
    }
}

#[derive(Clone, Copy)]
enum Operand {
    Local(usize),
    Int(ir::Value),
    Bool(ir::Value),
}
struct Locals {
    vars: Vec<Variable>,
    arrays: u32,
}
impl Locals {
    fn scalar(&self, local: Operand) -> Option<Variable> {
        let Operand::Local(i) = local else {
            return None;
        };
        (self.arrays & (1 << i) == 0).then(|| self.vars[i])
    }
    fn integer(&self, b: &mut FunctionBuilder<'_>, v: Operand) -> Option<ir::Value> {
        match v {
            Operand::Int(n) => Some(n),
            Operand::Local(_) => Some(b.use_var(self.scalar(v)?)),
            Operand::Bool(_) => None,
        }
    }
    fn truth(&self, b: &mut FunctionBuilder<'_>, v: Operand) -> Option<ir::Value> {
        if let Operand::Bool(b) = v {
            return Some(b);
        }
        let n = self.integer(b, v)?;
        Some(b.ins().icmp_imm(IntCC::NotEqual, n, 0))
    }
}
fn guard(b: &mut FunctionBuilder<'_>, bad: ir::Value, exit: ir::Block) {
    let ok = b.create_block();
    b.ins().brif(bad, exit, &[], ok, &[]);
    b.switch_to_block(ok);
}
fn binary(
    b: &mut FunctionBuilder<'_>,
    op: u16,
    x: ir::Value,
    y: ir::Value,
    exit: ir::Block,
) -> Option<Operand> {
    Some(Operand::Int(match op {
        4 => b.ins().iadd(x, y),
        5 => b.ins().isub(x, y),
        6 => b.ins().imul(x, y),
        7 | 8 => {
            // Neither division by zero nor MIN/-1 may reach native idiv.
            let zero = b.ins().icmp_imm(IntCC::Equal, y, 0);
            let min = b.ins().icmp_imm(IntCC::Equal, x, i64::MIN);
            let minus = b.ins().icmp_imm(IntCC::Equal, y, -1);
            let overflow = b.ins().band(min, minus);
            let bad = b.ins().bor(zero, overflow);
            guard(b, bad, exit);
            if op == 7 {
                b.ins().sdiv(x, y)
            } else {
                b.ins().srem(x, y)
            }
        }
        0x10 => b.ins().ishl(x, y),
        0x11 => b.ins().sshr(x, y),
        0x12 => {
            let a = b.ins().ireduce(types::I32, x);
            let c = b.ins().ireduce(types::I32, y);
            let n = b.ins().ushr(a, c);
            b.ins().uextend(types::I64, n)
        }
        0x16 => b.ins().bor(x, y),
        0x17 => b.ins().band(x, y),
        0x18 => b.ins().bxor(x, y),
        _ => {
            let cc = match op {
                0xc => IntCC::SignedLessThan,
                0xd => IntCC::SignedGreaterThan,
                0xe => IntCC::SignedLessThanOrEqual,
                0xf => IntCC::SignedGreaterThanOrEqual,
                0x13 | 0x4e => IntCC::Equal,
                0x14 | 0x4f => IntCC::NotEqual,
                _ => return None,
            };
            return Some(Operand::Bool(b.ins().icmp(cc, x, y)));
        }
    }))
}

fn emit(mut b: FunctionBuilder<'_>, p: &Plan, arrays: u32) -> Option<()> {
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    let frame = b.block_params(start)[0];
    let fuel = b.block_params(start)[1];
    let zero = b.ins().iconst(types::I64, 0);
    let mut vars = Vec::new();
    let offset = |i: usize| (i * std::mem::size_of::<Slot>()) as i32;
    for i in 0..p.names.len() {
        let var = b.declare_var(types::I64);
        let x = b.ins().load(types::I64, MemFlags::new(), frame, offset(i));
        b.def_var(var, x);
        vars.push(var);
    }
    let locals = Locals { vars, arrays };
    let counter = b.declare_var(types::I64);
    b.def_var(counter, zero);
    let head = b.create_block();
    let again = b.create_block();
    let finish = b.create_block();
    let poll = b.create_block();
    let exit = b.create_block();
    let mut labels = vec![None; p.code.len() + 1];
    labels[0] = Some(again);
    labels[p.code.len()] = Some(finish);
    for &(op, _) in &p.code {
        if let Op::Branch(_, dest) | Op::Jump(dest) = op {
            labels
                .get_mut(dest)?
                .get_or_insert_with(|| b.create_block());
        }
    }
    b.ins().jump(head, &[]);
    b.switch_to_block(head);
    let mut stack = Vec::new();
    let mut compound = false;
    let mut fallthrough = true;
    for (pc, &(op, ticks)) in p.code.iter().enumerate() {
        if let Some(label) = labels[pc].filter(|_| pc != 0) {
            // No joins with live values/references on the operand stack.
            if !stack.is_empty() || compound {
                return None;
            }
            if fallthrough {
                b.ins().jump(label, &[]);
            }
            b.switch_to_block(label);
            fallthrough = true;
        }
        if !fallthrough {
            return None;
        }
        if ticks != 0 {
            let count = b.use_var(counter);
            let count = b.ins().iadd_imm(count, i64::from(ticks));
            b.def_var(counter, count);
        }
        match op {
            Op::Tick => {}
            Op::Name(i) => stack.push(Operand::Local(i)),
            Op::Int(n) => stack.push(Operand::Int(b.ins().iconst(types::I64, n))),
            Op::Length | Op::Index => {
                let key = if matches!(op, Op::Index) {
                    Some(locals.integer(&mut b, stack.pop()?)?)
                } else {
                    None
                };
                let Operand::Local(i) = stack.pop()? else {
                    return None;
                };
                if arrays & (1 << i) == 0 {
                    return None;
                }
                let length = b.use_var(locals.vars[i]);
                let val = if let Some(key) = key {
                    // Unsigned comparison rejects negative indices too. The
                    // length of an array is immutable for this entire plan.
                    let bad = b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, key, length);
                    guard(&mut b, bad, exit);
                    let base = b.ins().load(
                        types::I64,
                        MemFlags::new(),
                        frame,
                        offset(i) + std::mem::offset_of!(Slot, data) as i32,
                    );
                    let bytes = b.ins().ishl_imm(key, 3);
                    let addr = b.ins().iadd(base, bytes);
                    b.ins().load(types::I64, MemFlags::new(), addr, 0)
                } else {
                    length
                };
                stack.push(Operand::Int(val));
            }
            Op::Drop => {
                stack.pop()?;
            }
            Op::Compound => {
                if compound {
                    return None;
                }
                compound = true;
            }
            Op::Set => {
                let value = locals.integer(&mut b, stack.pop()?)?;
                let local = locals.scalar(stack.pop()?)?;
                b.def_var(local, value);
                stack.push(Operand::Int(value));
            }
            Op::Binary(id) => {
                let rhs = locals.integer(&mut b, stack.pop()?)?;
                let target = stack.pop()?;
                let lhs = locals.integer(&mut b, target)?;
                let result = binary(&mut b, id, lhs, rhs, exit)?;
                if compound {
                    let Operand::Int(val) = result else {
                        return None;
                    };
                    b.def_var(locals.scalar(target)?, val);
                    compound = false;
                }
                stack.push(result);
            }
            Op::Unary(id) => {
                let target = stack.pop()?;
                if id == 0x1d {
                    let cond = locals.truth(&mut b, target)?;
                    stack.push(Operand::Bool(b.ins().icmp_imm(IntCC::Equal, cond, 0)));
                } else {
                    let x = locals.integer(&mut b, target)?;
                    let value = match id {
                        0x1c => b.ins().ineg(x),
                        0x1e => b.ins().bnot(x),
                        0x1f..=0x22 => {
                            let n = b
                                .ins()
                                .iadd_imm(x, if matches!(id, 0x1f | 0x21) { 1 } else { -1 });
                            b.def_var(locals.scalar(target)?, n);
                            // KS post-- yields the updated value.
                            if id == 0x21 {
                                x
                            } else {
                                n
                            }
                        }
                        _ => return None,
                    };
                    stack.push(Operand::Int(value));
                }
            }
            Op::Branch(when, dest) => {
                let cond = locals.truth(&mut b, stack.pop()?)?;
                if !stack.is_empty() || compound {
                    return None;
                }
                let next = b.create_block();
                let target = labels[dest]?;
                let (yes, no) = if when { (target, next) } else { (next, target) };
                b.ins().brif(cond, yes, &[], no, &[]);
                b.switch_to_block(next);
            }
            Op::Jump(dest) => {
                if !stack.is_empty() || compound {
                    return None;
                }
                b.ins().jump(labels[dest]?, &[]);
                fallthrough = false;
            }
        }
    }
    if !stack.is_empty() || compound {
        return None;
    }
    if fallthrough {
        b.ins().jump(finish, &[]);
    }
    b.switch_to_block(again);
    let count = b.use_var(counter);
    let due = b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, count, fuel);
    b.ins().brif(due, poll, &[], head, &[]);
    for block in [poll, finish] {
        b.switch_to_block(block);
        let count = b.use_var(counter);
        for (i, &var) in locals.vars.iter().enumerate() {
            if arrays & (1 << i) == 0 {
                let x = b.use_var(var);
                b.ins().store(MemFlags::new(), x, frame, offset(i));
            }
        }
        let status = if block == poll {
            b.ins().ineg(count)
        } else {
            count
        };
        b.ins().return_(&[status]);
    }
    // A guard failed. No writes in this batch have escaped.
    b.switch_to_block(exit);
    b.ins().return_(&[zero]);
    b.seal_all_blocks();
    b.finalize();
    Some(())
}

pub(super) fn compile(p: &Plan, arrays: u32) -> Option<Native> {
    build(|b| emit(b, p, arrays))
}

// Keep the selector's scalar-only ABI hidden behind a separate wrapper. No
// pointer from the VM is passed to the generated comparison chain.
pub(super) struct Selector(Native);
impl Selector {
    pub(super) fn compile(keys: &[i64]) -> Option<Self> {
        build(|mut b| {
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            let key = b.block_params(entry)[1];
            let mut selected = b.ins().iconst(types::I64, keys.len() as i64);
            // First matching case wins even if several labels are identical.
            for (index, &constant) in keys.iter().enumerate().rev() {
                let hit = b.ins().icmp_imm(IntCC::Equal, key, constant);
                let index = b.ins().iconst(types::I64, index as i64);
                selected = b.ins().select(hit, index, selected);
            }
            b.ins().return_(&[selected]);
            b.seal_all_blocks();
            b.finalize();
            Some(())
        })
        .map(Self)
    }

    pub(super) fn select(&self, key: i64) -> usize {
        // SAFETY: this wrapper is created only by the emitter above, whose
        // code reads the second argument exclusively and has no memory ops.
        unsafe { self.0.run(std::ptr::null_mut(), key) as usize }
    }
}

pub(super) fn build(lower: impl FnOnce(FunctionBuilder<'_>) -> Option<()>) -> Option<Native> {
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").ok()?;
    let isa = cranelift_native::builder()
        .ok()?
        .finish(settings::Flags::new(flags))
        .ok()?;
    let jit = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut memory = ExecutableMemory(Some(JITModule::new(jit)));
    let module = memory.0.as_mut()?;
    let mut ctx = module.make_context();
    let ptr = module.target_config().pointer_type();
    if ptr != types::I64 {
        return None;
    }
    ctx.func
        .signature
        .params
        .extend([AbiParam::new(ptr), AbiParam::new(types::I64)]);
    ctx.func.signature.returns.push(AbiParam::new(types::I64));
    let id = module
        .declare_function("ks_region", Linkage::Local, &ctx.func.signature)
        .ok()?;
    let mut frontend = FunctionBuilderContext::new();
    lower(FunctionBuilder::new(&mut ctx.func, &mut frontend))?;
    module.define_function(id, &mut ctx).ok()?;
    module.finalize_definitions().ok()?;
    // SAFETY: the module's native C calling convention and signature match
    // Entry. The owning module is retained by Native for its entire lifetime.
    let entry =
        unsafe { std::mem::transmute::<*const u8, Entry>(module.get_finalized_function(id)) };
    Some(Native {
        entry,
        _memory: memory,
    })
}
