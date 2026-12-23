//! Decoder for compiled KS records. Templates stay in the mounted database.
use super::parser::Stmt;
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Debug)]
pub struct Instruction {
    pub at: usize,
    pub end: usize,
    pub op: u16,
    pub text: String,
    pub number: i32,
    pub real: f64,
    pub integer: i64,
    pub offsets: Vec<u32>,
}
#[derive(Clone, Debug)]
pub struct Program {
    pub instructions: Vec<Instruction>,
    pub positions: HashMap<usize, usize>,
}
impl Program {
    pub fn jump(&self, offset: usize) -> Result<usize, String> {
        self.positions
            .get(&offset)
            .copied()
            .ok_or_else(|| format!("KS bytecode jump outside instruction boundary: {offset:#x}"))
    }
    pub fn function_body(&self, mut p: usize, anonymous: bool) -> Result<(Vec<String>, usize), String> {
        let code = &self.instructions;
        let expect = |at: usize, op| {
            if code.get(at).is_some_and(|i| i.op == op) { Ok(()) }
            else { Err(format!("unsupported compiled function prologue at instruction {at}")) }
        };
        expect(p, 0x29)?;
        p += 1;
        if anonymous {
            if !code.get(p).is_some_and(|i| matches!(i.op, 0xb | 0x2d)) {
                return Err("invalid anonymous function argument binding".into());
            }
            p += 1;
        } else {
            for op in [2, 0x2b, 0x38] { expect(p, op)?; p += 1; }
            // Both discard forms are emitted by 5.3, depending on the
            // declaration's surrounding statement (e.g. a loop or callback).
            if !code.get(p).is_some_and(|i| matches!(i.op, 0xb | 0x2d)) {
                return Err("invalid named function argument binding".into());
            }
            p += 1;
        }
        let mut params = Vec::new();
        while code.get(p).is_some_and(|i| i.op == 0x36) {
            for (n, op) in [0x36, 3, 0x31, 2, 0x2b, 0x2c].into_iter().enumerate() {
                expect(p + n, op)?;
            }
            if code[p + 1].number as usize != params.len()
                || !code.get(p + 6).is_some_and(|i| matches!(i.op, 0xb | 0x2d)) {
                return Err("invalid compiled KS parameter binding".into());
            }
            params.push(code[p + 3].text.clone());
            p += 7;
        }
        if !code.get(p).is_some_and(|i| matches!(i.op, 0xb | 0x2d)) {
            return Err("invalid compiled KS argument cleanup".into());
        }
        Ok((params, p + 1))
    }
}
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl Reader<'_> {
    fn bytes(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or("KS bytecode offset overflow")?;
        let data = self
            .bytes
            .get(self.pos..end)
            .ok_or("truncated KS bytecode")?;
        self.pos = end;
        Ok(data)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn text(&mut self, n: usize) -> Result<String, String> {
        Ok(crate::db::decode(self.bytes(n)?))
    }
    fn wide_text(&mut self, units: usize) -> Result<String, String> {
        let bytes = self.bytes(units.checked_mul(2).ok_or("KS string length overflow")?)?;
        char::decode_utf16(bytes.as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes))
            .collect::<Result<String, _>>()
            .map_err(|_| "Invalid UTF-16 in KS bytecode".into())
    }
}
pub fn parse(bytes: &[u8]) -> Result<Vec<Stmt>, String> {
    let mut r = Reader { bytes, pos: 0 };
    let mut instructions = Vec::new();
    let mut positions = HashMap::new();
    while r.pos < bytes.len() {
        let at = r.pos;
        r.u32()?;
        r.u16()?; // source span retained by the original compiler
        let op = r.u16()?;
        let mut i = Instruction {
            at,
            end: 0,
            op,
            text: String::new(),
            number: 0,
            real: 0.0,
            integer: 0,
            offsets: vec![],
        };
        match op {
            1 | 0x34 => {
                let n = r.u16()? as usize;
                i.text = r.text(n)?;
            }
            // Wide operands count UTF-16 code units. Keep the original opcode:
            // a branch can skip it, and a KS handler can catch it at execution.
            0x50 | 0x51 => {
                let n = if op == 0x50 { r.u8()? as usize } else { r.u16()? as usize };
                i.text = r.wide_text(n)?;
            }
            2 | 0x28 | 0x37 => {
                let n = r.u8()? as usize;
                i.text = r.text(n)?;
                if matches!(op, 0x28 | 0x37) {
                    i.number = r.u32()? as i32;
                }
            }
            3 | 0x1a | 0x1b | 0x23 | 0x55 | 0x5c => i.number = r.u32()? as i32,
            0x3f => i.real = f64::from_le_bytes(r.bytes(8)?.try_into().unwrap()),
            0x56 => i.integer = i64::from_le_bytes(r.bytes(8)?.try_into().unwrap()),
            0x2a | 0x30 => i.number = r.u8()? as i32,
            0x26 => i.number = r.u16()? as i32,
            0x3a => {
                for _ in 0..3 {
                    i.offsets.push(r.u32()?);
                }
            }
            0x3d | 0x3e => {
                i.number = r.u32()? as i32;
                i.offsets.push(r.u16()? as u32);
            }
            0
            | 4..=0x19
            | 0x1c..=0x22
            | 0x24..=0x25
            | 0x27
            | 0x29
            | 0x2b..=0x2f
            | 0x31..=0x33
            | 0x35..=0x36 | 0x38..=0x39
            | 0x3b..=0x3c | 0x40..=0x42 | 0x4c..=0x4f => {}
            _ => return Err(format!("unsupported KS bytecode opcode {op:#x} at {at:#x}")),
        }
        i.end = r.pos;
        positions.insert(at, instructions.len());
        instructions.push(i);
    }
    let program = Arc::new(Program {
        instructions,
        positions,
    });
    for i in &program.instructions {
        if matches!(i.op, 0x1a | 0x1b | 0x23 | 0x3d | 0x3e | 0x55 | 0x5c) {
            let target = (i.end as i64 - if matches!(i.op, 0x3d | 0x3e) { 2 } else { 0 })
                .checked_add(i.number as i64)
                .filter(|n| *n >= 0)
                .ok_or("invalid KS branch")?;
            program.jump(target as usize)?;
        }
    }
    let mut ast = Vec::new();
    for i in &program.instructions {
        if !matches!(i.op, 0x28 | 0x37) {
            continue;
        }
        let (params, body) = program.function_body(program.jump(i.number as u32 as usize)?, false)?;
        let function = Stmt::Function(
            i.text.clone(),
            params,
            Arc::new(vec![Stmt::Compiled(program.clone(), body)]),
        );
        ast.push(if i.op == 0x37 { Stmt::Synchronized(Box::new(function)) } else { function });
    }
    let mut main = program
        .instructions
        .iter()
        .take_while(|i| matches!(i.op, 0x28 | 0x37))
        .count();
    if program.instructions.get(main).is_some_and(|i| i.op == 0xb) {
        main += 1;
    }
    ast.push(Stmt::Compiled(program, main));
    Ok(ast)
}

/// Validate persistent executable input without running it. In addition to the
/// decoder's branches, exception tables and anonymous entries must be complete.
pub(crate) fn validate(bytes: &[u8]) -> Result<(), String> {
    let ast = parse(bytes)?;
    let Some(Stmt::Compiled(program, _)) = ast.last() else { return Err("KS program entry missing".into()); };
    if !program.instructions.last().is_some_and(|i| i.op == 0) {
        return Err("KS bytecode end marker missing".into());
    }
    for i in &program.instructions {
        if i.op == 0x3a {
            let catch = i.at.checked_add(12).and_then(|n| n.checked_add(i.offsets[0] as usize)).ok_or("KS exception offset overflow")?;
            let end = i.at.checked_add(20).and_then(|n| n.checked_add(i.offsets[2] as usize)).ok_or("KS exception offset overflow")?;
            program.jump(catch)?; program.jump(end)?;
            if catch < i.end || end <= catch { return Err("Invalid KS exception table".into()); }
            if i.offsets[1] != 0 {
                let finally = i.at.checked_add(16).and_then(|n| n.checked_add(i.offsets[1] as usize)).ok_or("KS exception offset overflow")?;
                program.jump(finally)?;
                if finally <= catch || finally >= end { return Err("Invalid KS finally table".into()); }
            }
        } else if matches!(i.op, 0x55 | 0x5c) {
            program.function_body(program.jump(i.end)?, true)?;
        }
    }
    Ok(())
}
