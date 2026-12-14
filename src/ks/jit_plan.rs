//! Both front ends produce the same small stack language. Each instruction
//! carries its cost in interpreter ticks, including source-only statement ticks.
use super::{Expr, Number, Program, Stmt};
use crate::ks::compiler::binary_opcode;

const MAX_OPS: usize = 192;
const MAX_NAMES: usize = 32;
#[derive(Clone, Copy, Hash, Eq, PartialEq)]
pub(super) enum Op {
    Tick,
    Name(usize),
    Int(i64),
    Length,
    Index,
    Unary(u16),
    Binary(u16),
    Compound,
    Set,
    Drop,
    Branch(bool, usize),
    Jump(usize),
}
#[derive(Default, Hash, Eq, PartialEq)]
pub(super) struct Plan {
    pub names: Vec<String>,
    pub code: Vec<(Op, u16)>,
}

impl Plan {
    fn emit(&mut self, op: Op, ticks: u16) -> Option<()> {
        if self.code.len() >= MAX_OPS {
            return None;
        }
        self.code.push((op, ticks));
        Some(())
    }
    fn name(&mut self, name: &str, ticks: u16) -> Option<()> {
        if name.is_empty() || name.len() > 128 || name.contains('\0') || name == "this" {
            return None;
        }
        let index = self
            .names
            .iter()
            .position(|v| v == name)
            .unwrap_or(self.names.len());
        if index == self.names.len() {
            if index >= MAX_NAMES {
                return None;
            }
            self.names.push(name.to_owned());
        }
        self.emit(Op::Name(index), ticks)
    }
    fn expression(&mut self, e: &Expr, depth: usize) -> Option<()> {
        // Only outer statements write. Hence no reordering of AST operands
        // through a nested assignment or a postfix increment.
        if depth > 32 {
            return None;
        }
        match e {
            Expr::Number(Number::Integer(v)) => self.emit(Op::Int(*v), 1),
            Expr::Name(n) => self.name(n, 1),
            Expr::Member(base, key) => {
                let Expr::Name(n) = base.as_ref() else {
                    return None;
                };
                self.name(n, 1)?;
                if matches!(key.as_ref(), Expr::String(s) if s == "length") {
                    self.emit(Op::Length, 2)
                } else {
                    self.expression(key, depth + 1)?;
                    self.emit(Op::Index, 1)
                }
            }
            Expr::Binary(op, a, b) => {
                let id = binary_opcode(op)?;
                self.expression(a, depth + 1)?;
                self.expression(b, depth + 1)?;
                self.emit(Op::Binary(id), 1)
            }
            Expr::Unary(op, a) => {
                let id = match op.as_str() {
                    "-" => 0x1c,
                    "!" => 0x1d,
                    "~" => 0x1e,
                    _ => return None,
                };
                self.expression(a, depth + 1)?;
                self.emit(Op::Unary(id), 1)
            }
            _ => None,
        }
    }
    fn update(&mut self, e: &Expr) -> Option<()> {
        match e {
            Expr::Binary(op, a, b) => {
                let Expr::Name(n) = a.as_ref() else {
                    return None;
                };
                if op == "=" {
                    self.name(n, 0)?;
                    self.expression(b, 0)?;
                    self.emit(Op::Set, 1)?;
                } else {
                    let id = binary_opcode(op.strip_suffix('=')?)?;
                    if !matches!(id, 4..=8 | 0x10..=0x12 | 0x16..=0x18) {
                        return None;
                    }
                    self.name(n, 1)?;
                    self.expression(b, 0)?;
                    self.emit(Op::Compound, 0)?;
                    self.emit(Op::Binary(id), 1)?;
                }
            }
            Expr::Unary(op, a) => {
                let Expr::Name(n) = a.as_ref() else {
                    return None;
                };
                let id = match op.as_str() {
                    "++" | "post++" => 0x1f,
                    "--" | "post--" => 0x20,
                    _ => return None,
                };
                self.name(n, 1)?;
                self.emit(Op::Unary(id), 1)?;
            }
            _ => return None,
        }
        self.emit(Op::Drop, 0)
    }
    fn statement(&mut self, s: &Stmt, depth: usize) -> Option<()> {
        if depth > 32 {
            return None;
        }
        self.emit(Op::Tick, 1)?;
        match s.unlocated() {
            Stmt::Empty => {}
            Stmt::Block(list) => {
                for child in list {
                    self.statement(child, depth + 1)?;
                }
            }
            Stmt::Var(vars) => {
                for (n, v) in vars {
                    // A var is only admitted when already bound in this exact
                    // activation by the interpreted prefix.
                    self.name(n, 0)?;
                    self.expression(v.as_ref()?, 0)?;
                    self.emit(Op::Set, 0)?;
                    self.emit(Op::Drop, 0)?;
                }
            }
            Stmt::Expression(e) => self.update(e)?,
            Stmt::If(c, yes, no) => {
                self.expression(c, 0)?;
                let branch = self.code.len();
                self.emit(Op::Branch(false, 0), 0)?;
                self.statement(yes, depth + 1)?;
                if let Some(no) = no {
                    let jump = self.code.len();
                    self.emit(Op::Jump(0), 0)?;
                    self.code[branch].0 = Op::Branch(false, self.code.len());
                    self.statement(no, depth + 1)?;
                    self.code[jump].0 = Op::Jump(self.code.len());
                } else {
                    self.code[branch].0 = Op::Branch(false, self.code.len());
                }
            }
            _ => return None,
        }
        Some(())
    }
    pub(super) fn source(s: &Stmt) -> Option<Self> {
        let mut p = Self::default();
        let (cond, body, step) = match s {
            Stmt::For(_, Some(c), step, body) => {
                p.emit(Op::Tick, 1)?;
                (c, body, step.as_ref())
            }
            Stmt::While(c, body) => (c, body, None),
            Stmt::Do(body, c) => {
                p.statement(body, 0)?;
                p.expression(c, 0)?;
                p.emit(Op::Branch(true, 0), 0)?;
                return Some(p);
            }
            _ => return None,
        };
        p.expression(cond, 0)?;
        let branch = p.code.len();
        p.emit(Op::Branch(false, 0), 0)?;
        p.statement(body, 0)?;
        if let Some(step) = step {
            p.update(step)?;
        }
        p.emit(Op::Jump(0), 0)?;
        p.code[branch].0 = Op::Branch(false, p.code.len());
        Some(p)
    }
    pub(super) fn bytecode(p: &Program, first: usize, end: usize) -> Option<Self> {
        let instructions = p.instructions.get(first..end)?;
        if instructions.len() > MAX_OPS {
            return None;
        }
        let mut plan = Self::default();
        for (pc, i) in instructions.iter().enumerate() {
            let op = match i.op {
                2 if instructions.get(pc + 1).is_some_and(|i| i.op == 0x2f)
                    && i.text == "length" =>
                {
                    Op::Tick
                }
                2 => {
                    plan.name(&i.text, 1)?;
                    continue;
                }
                3 => Op::Int(i.number as i64),
                0x56 => Op::Int(i.integer),
                4..=8 | 0xc..=0x14 | 0x16..=0x18 | 0x4e..=0x4f => Op::Binary(i.op),
                9 | 0x2c => Op::Set,
                0xa => Op::Compound,
                0xb => Op::Drop,
                0x2d if pc > 0 && instructions[pc - 1].op == 0x2c => Op::Drop,
                0x1c..=0x22 => Op::Unary(i.op),
                0x24 => Op::Tick,
                0x2f if pc > 0
                    && instructions[pc - 1].op == 2
                    && instructions[pc - 1].text == "length" =>
                {
                    Op::Length
                }
                0x31 => Op::Index,
                0x1a | 0x1b | 0x23 => {
                    let offset = i.end.checked_add_signed(i.number as isize)?;
                    let dest = p.jump(offset).ok()?.checked_sub(first)?;
                    if dest > instructions.len() {
                        return None;
                    }
                    // One back edge only. Every other branch goes forward.
                    if pc + 1 == instructions.len() {
                        if dest != 0 {
                            return None;
                        }
                    } else if dest <= pc {
                        return None;
                    }
                    if i.op == 0x23 {
                        Op::Jump(dest)
                    } else {
                        Op::Branch(i.op == 0x1b, dest)
                    }
                }
                _ => return None,
            };
            // Compiled minus and complement re-enter eval(Unary(Name)).
            plan.emit(op, if matches!(i.op, 0x1c | 0x1e) { 3 } else { 1 })?;
        }
        Some(plan)
    }
}
