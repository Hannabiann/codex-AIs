//! KS 5.3 bytecode emission. No native compiler or executable is required.
use super::{
    number::Number,
    parser::{self, Expr, Part, Stmt},
};
use std::sync::Arc;

type Result<T> = std::result::Result<T, String>;
#[derive(Default)]
struct Region {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    loop_: bool,
    finally_depth: usize,
    try_depth: usize,
}
#[derive(Default)]
struct Emitter {
    code: Vec<u8>,
    regions: Vec<Region>,
    finally_depth: usize,
    try_depth: usize,
    declare: bool,
    source: u32,
    span: u16,
    source_positions: Vec<u32>,
}
impl Emitter {
    fn op(&mut self, op: u16) -> usize {
        let at = self.code.len();
        self.code.extend(self.source.to_le_bytes());
        self.code.extend(self.span.to_le_bytes());
        self.code.extend(op.to_le_bytes());
        at
    }
    fn string(&mut self, op: u16, s: &str) -> Result<usize> {
        let (b, _, bad) = encoding_rs::WINDOWS_1251.encode(s);
        if bad {
            return Err("KS 5.3: текст вне Windows-1251".into());
        }
        let at = self.op(op);
        if matches!(op, 2 | 0x28 | 0x37) {
            self.code
                .push(u8::try_from(b.len()).map_err(|_| "KS identifier exceeds 255 bytes")?);
        } else {
            self.code.extend(
                u16::try_from(b.len())
                    .map_err(|_| "KS string exceeds 65535 bytes")?
                    .to_le_bytes(),
            );
        }
        self.code.extend_from_slice(&b);
        Ok(at)
    }
    fn int(&mut self, n: i64) {
        if let Ok(n) = i32::try_from(n) {
            self.op(3);
            self.code.extend(n.to_le_bytes());
        } else {
            self.op(0x56);
            self.code.extend(n.to_le_bytes());
        }
    }
    fn call(&mut self, op: u16, count: usize) -> Result<()> {
        self.op(op);
        self.code
            .push(u8::try_from(count).map_err(|_| "KS call exceeds 255 arguments")?);
        Ok(())
    }
    fn jump(&mut self, op: u16) -> usize {
        let at = self.op(op);
        self.code.extend(0i32.to_le_bytes());
        at + 8
    }
    fn patch(&mut self, at: usize, target: usize) -> Result<()> {
        let delta =
            i32::try_from(target as i64 - (at + 4) as i64).map_err(|_| "KS branch is too far")?;
        self.code[at..at + 4].copy_from_slice(&delta.to_le_bytes());
        Ok(())
    }
    fn here(&mut self, at: usize) -> Result<()> {
        self.patch(at, self.code.len())
    }
    fn named(&mut self, n: &str) -> Result<()> {
        match n {
            "true" | "false" => {
                self.op(0x26);
                self.code.extend(u16::from(n == "true").to_le_bytes());
            }
            "null" | "undefined" => {
                self.op(0x25);
            }
            "this" => {
                self.op(0x2e);
            }
            _ => {
                self.string(2, n)?;
            }
        }
        Ok(())
    }
    fn expression(&mut self, e: &Expr) -> Result<()> {
        match e {
            Expr::Name(n) => self.named(n)?,
            Expr::String(s) => {
                self.string(0x34, s)?;
            }
            Expr::Number(Number::Integer(n)) => self.int(*n),
            Expr::Number(Number::Real(n)) => {
                self.op(0x3f);
                self.code.extend(n.to_le_bytes());
            }
            Expr::Regex(pattern, flags) => {
                self.named("RegExp")?;
                self.string(0x34, pattern)?;
                self.string(0x34, flags)?;
                self.call(0x30, 2)?;
                self.op(0xb);
            }
            Expr::Member(base, key) => {
                self.expression(base)?;
                if let Expr::String(s) = &**key {
                    if s.chars()
                        .next()
                        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
                        && s.chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                    {
                        self.string(2, s)?;
                        self.op(0x2f);
                    } else {
                        self.expression(key)?;
                        self.op(0x31);
                    }
                } else {
                    self.expression(key)?;
                    self.op(0x31);
                }
            }
            Expr::Call(f, args) => {
                self.expression(f)?;
                for a in args {
                    self.expression(a)?;
                }
                self.call(0x2a, args.len())?;
            }
            Expr::Unary(op, a) if op == "new" => {
                let (f, args) = match &**a {
                    Expr::Call(f, args) => (&**f, args.as_slice()),
                    f => (f, &[][..]),
                };
                self.expression(f)?;
                for a in args {
                    self.expression(a)?;
                }
                self.call(0x30, args.len())?;
                self.op(0xb);
            }
            Expr::Unary(op, a) => {
                self.expression(a)?;
                let n = match op.as_str() {
                    "+" => return Ok(()),
                    "-" => 0x1c,
                    "!" => 0x1d,
                    "~" => 0x1e,
                    "++" => 0x1f,
                    "--" => 0x20,
                    "post++" => 0x21,
                    "post--" => 0x22,
                    "typeof" => 0x40,
                    "delete" => 0x41,
                    "void" => 0x42,
                    _ => return Err(format!("KS compiler unary {op}")),
                };
                self.op(n);
            }
            Expr::Binary(op, a, b) if op == "&&" || op == "||" => {
                self.expression(a)?;
                self.op(0x19);
                let end = self.jump(if op == "&&" { 0x1a } else { 0x1b });
                self.op(0xb);
                self.expression(b)?;
                self.here(end)?;
            }
            Expr::Binary(op, a, b) if op == "," => {
                self.expression(a)?;
                self.op(0xb);
                self.expression(b)?;
            }
            Expr::Binary(op, a, b) if op == "=" => {
                self.expression(a)?;
                self.expression(b)?;
                self.op(if self.declare { 0x2c } else { 9 });
            }
            Expr::Binary(op, a, b) => {
                let compound = op.ends_with('=')
                    && !matches!(op.as_str(), "==" | "===" | "!=" | "!==" | "<=" | ">=");
                let op = if compound { &op[..op.len() - 1] } else { op };
                self.expression(a)?;
                self.expression(b)?;
                if compound {
                    self.op(0xa);
                }
                self.op(match op {
                    "+" => 4,
                    "-" => 5,
                    "*" => 6,
                    "/" => 7,
                    "%" => 8,
                    "<" => 0xc,
                    ">" => 0xd,
                    "<=" => 0xe,
                    ">=" => 0xf,
                    "<<" => 0x10,
                    ">>" => 0x11,
                    ">>>" => 0x12,
                    "==" => 0x13,
                    "!=" => 0x14,
                    "|" => 0x16,
                    "&" => 0x17,
                    "^" => 0x18,
                    "instanceof" => 0x4c,
                    "in" => 0x4d,
                    "===" => 0x4e,
                    "!==" => 0x4f,
                    _ => return Err(format!("KS compiler binary {op}")),
                });
            }
            Expr::Conditional(c, a, b) => {
                self.expression(c)?;
                let no = self.jump(0x1a);
                self.expression(a)?;
                let end = self.jump(0x23);
                self.here(no)?;
                self.expression(b)?;
                self.here(end)?;
            }
            Expr::Array(items) => {
                self.named("Array")?;
                self.call(0x30, 0)?;
                self.op(0xb);
                for (i, e) in items.iter().enumerate() {
                    self.op(0x36);
                    self.int(i as i64);
                    self.op(0x31);
                    self.expression(e)?;
                    self.op(9);
                    self.op(0xb);
                }
            }
            Expr::Object(items) => {
                self.named("Object")?;
                self.call(0x30, 0)?;
                self.op(0xb);
                for (k, e) in items {
                    self.op(0x36);
                    self.string(0x34, k)?;
                    self.op(0x31);
                    self.expression(e)?;
                    self.op(9);
                    self.op(0xb);
                }
            }
            Expr::Function(name, params, body, declare) => {
                if name.is_some() {
                    return Err(
                        "Named function expression must be lifted before compilation".into(),
                    );
                }
                let synchronized = match body.as_slice() {
                    [s] => match s.unlocated() {
                        Stmt::Synchronized(s) => match s.unlocated() {
                            Stmt::Block(b) => Some(b.as_slice()),
                            _ => None,
                        },
                        _ => None,
                    },
                    _ => None,
                };
                let end = self.jump(if synchronized.is_some() { 0x5c } else { 0x55 });
                self.function(None, params, synchronized.unwrap_or(body), *declare)?;
                self.here(end)?;
            }
        }
        Ok(())
    }
    fn function(
        &mut self,
        name: Option<&str>,
        params: &[String],
        body: &[Stmt],
        declare: bool,
    ) -> Result<()> {
        let saved = (
            std::mem::take(&mut self.regions),
            self.finally_depth,
            self.declare,
            self.try_depth,
        );
        self.finally_depth = 0;
        self.try_depth = 0;
        self.declare = declare;
        self.op(0x29);
        if let Some(name) = name {
            self.string(2, name)?;
            self.op(0x2b);
            self.op(0x38);
        }
        self.op(0xb);
        for (i, param) in params.iter().enumerate() {
            self.op(0x36);
            self.int(i as i64);
            self.op(0x31);
            self.string(2, param)?;
            self.op(0x2b);
            self.op(0x2c);
            self.op(0xb);
        }
        self.op(0xb);
        self.list(body)?;
        self.op(0x25);
        self.op(0x27);
        self.regions = saved.0;
        self.finally_depth = saved.1;
        self.declare = saved.2;
        self.try_depth = saved.3;
        Ok(())
    }
    fn list(&mut self, body: &[Stmt]) -> Result<()> {
        for s in body {
            crate::execution::check()?;
            self.statement(s)?;
        }
        Ok(())
    }
    fn region(&mut self, loop_: bool) {
        self.regions.push(Region {
            loop_,
            finally_depth: self.finally_depth,
            try_depth: self.try_depth,
            ..Default::default()
        });
    }
    fn end_region(&mut self, continue_at: usize) -> Result<()> {
        let r = self.regions.pop().unwrap();
        for p in r.breaks {
            self.here(p)?;
        }
        for p in r.continues {
            self.patch(p, continue_at)?;
        }
        Ok(())
    }
    fn statement(&mut self, s: &Stmt) -> Result<()> {
        match s {
            Stmt::Located(span, s) => {
                let saved = (self.source, self.span);
                self.source = self.source_positions[span.start];
                self.span =
                    (self.source_positions[span.end] - self.source).min(u16::MAX as u32) as u16;
                self.statement(s)?;
                self.source = saved.0;
                self.span = saved.1;
            }
            Stmt::Empty | Stmt::Function(..) => {}
            Stmt::Synchronized(s) if matches!(s.unlocated(), Stmt::Function(..)) => {}
            Stmt::Compiled(..) => {
                return Err("Cannot recompile an opaque bytecode statement".into())
            }
            Stmt::Synchronized(_) => {
                return Err("KS synchronized statement must be a named function".into())
            }
            Stmt::Block(body) => self.list(body)?,
            Stmt::Expression(e) => {
                self.expression(e)?;
                self.op(0xb);
            }
            Stmt::Var(items) => {
                for (n, value) in items {
                    self.string(2, n)?;
                    if let Some(e) = value {
                        self.expression(e)?;
                        self.op(0x2c);
                    }
                    self.op(0x2d);
                }
            }
            Stmt::Template(parts) => {
                for p in parts {
                    match p {
                        Part::Text(s) => {
                            let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(s);
                            if bad {
                                return Err("KS 5.3: текст вне Windows-1251".into());
                            }
                            for part in bytes.chunks(60000) {
                                self.op(1);
                                self.code.extend((part.len() as u16).to_le_bytes());
                                self.code.extend_from_slice(part);
                            }
                        }
                        Part::Value(e) | Part::LocatedValue(_, e) => {
                            self.expression(e)?;
                            self.op(0x15);
                        }
                    }
                }
            }
            Stmt::If(c, a, b) => {
                self.expression(c)?;
                let no = self.jump(0x1a);
                self.statement(a)?;
                if let Some(b) = b {
                    let end = self.jump(0x23);
                    self.here(no)?;
                    self.statement(b)?;
                    self.here(end)?;
                } else {
                    self.here(no)?;
                }
            }
            Stmt::While(c, b) => {
                self.region(true);
                let start = self.code.len();
                self.expression(c)?;
                let end = self.jump(0x1a);
                self.statement(b)?;
                let back = self.jump(0x23);
                self.patch(back, start)?;
                self.here(end)?;
                self.end_region(start)?;
            }
            Stmt::Do(b, c) => {
                self.region(true);
                let start = self.code.len();
                self.statement(b)?;
                let next = self.code.len();
                self.expression(c)?;
                let back = self.jump(0x1b);
                self.patch(back, start)?;
                self.end_region(next)?;
            }
            Stmt::For(init, c, step, b) => {
                if let Some(init) = init {
                    self.statement(init)?;
                }
                self.region(true);
                let start = self.code.len();
                let end = if let Some(c) = c {
                    self.expression(c)?;
                    Some(self.jump(0x1a))
                } else {
                    None
                };
                self.statement(b)?;
                let next = self.code.len();
                if let Some(e) = step {
                    self.expression(e)?;
                    self.op(0xb);
                }
                let back = self.jump(0x23);
                self.patch(back, start)?;
                if let Some(end) = end {
                    self.here(end)?;
                }
                self.end_region(next)?;
            }
            Stmt::ForIn(binding, source, body) => {
                let target = match binding.unlocated() {
                    Stmt::Var(v) if v.len() == 1 => {
                        self.statement(binding)?;
                        Expr::Name(v[0].0.clone())
                    }
                    Stmt::Expression(e) => e.clone(),
                    _ => return Err("Invalid KS for-in binding".into()),
                };
                self.int(0);
                self.region(true);
                let start = self.code.len();
                self.expression(&target)?;
                self.expression(source)?;
                self.op(0x35);
                let end = self.jump(0x1a);
                self.statement(body)?;
                let back = self.jump(0x23);
                self.patch(back, start)?;
                self.here(end)?;
                self.end_region(start)?;
                self.op(0xb);
            }
            Stmt::Return(e) => {
                if let Some(e) = e {
                    self.expression(e)?;
                } else {
                    self.op(0x25);
                }
                self.op(0x27);
            }
            Stmt::Break | Stmt::Continue => {
                let cont = matches!(s, Stmt::Continue);
                let index = self
                    .regions
                    .iter()
                    .rposition(|r| !cont || r.loop_)
                    .ok_or_else(|| {
                        format!(
                            "KS break/continue outside loop/switch at source byte {}",
                            self.source
                        )
                    })?;
                let escape = self.finally_depth > self.regions[index].finally_depth;
                let unwind = self.try_depth.saturating_sub(self.regions[index].try_depth);
                for _ in index + 1..self.regions.len() {
                    self.op(0x2d);
                }
                let p = self.jump(if escape {
                    0x3e
                } else if unwind > 0 {
                    0x3d
                } else {
                    0x23
                });
                if escape || unwind > 0 {
                    let count = u16::try_from(unwind)
                        .ok()
                        .filter(|n| *n < 0x8000)
                        .ok_or("Too many nested KS exception handlers")?;
                    self.code
                        .extend((count | if escape { 0x8000 } else { 0 }).to_le_bytes());
                }
                if cont {
                    self.regions[index].continues.push(p);
                } else {
                    self.regions[index].breaks.push(p);
                }
            }
            Stmt::Throw(e) => {
                self.expression(e)?;
                self.op(0x39);
            }
            Stmt::Rethrow => {
                self.op(0x25);
                self.op(0x39);
            }
            Stmt::Try(body, catch, finally) => {
                let at = self.op(0x3a);
                self.code.extend([0u8; 12]);
                self.try_depth += 1;
                self.statement(body)?;
                self.op(0x3b);
                self.patch(at + 8, self.code.len())?;
                self.try_depth -= 1;
                if let Some(c) = catch {
                    if c.name.is_empty() {
                        self.op(0xb);
                    } else {
                        self.string(2, &c.name)?;
                        self.op(0x2b);
                        self.op(if c.declare { 0x2c } else { 9 });
                        self.op(0xb);
                    }
                    self.finally_depth += 1;
                    self.statement(&c.body)?;
                    self.finally_depth -= 1;
                    self.op(0x3c);
                } else {
                    self.op(0xb);
                    self.op(0x25);
                    self.op(0x39);
                }
                if let Some(cleanup) = finally {
                    self.patch(at + 12, self.code.len())?;
                    self.finally_depth += 1;
                    self.statement(cleanup)?;
                    self.finally_depth -= 1;
                    self.op(0x3c);
                }
                self.patch(at + 16, self.code.len())?;
            }
            Stmt::With(e, b) => {
                self.expression(e)?;
                self.op(0x32);
                self.statement(b)?;
                self.op(0x33);
            }
            Stmt::Switch(e, prelude, cases) => {
                self.expression(e)?;
                self.region(false);
                self.list(prelude)?;
                let mut targets = Vec::new();
                let mut default = None;
                for (i, (value, _)) in cases.iter().enumerate() {
                    if let Some(value) = value {
                        self.op(0x36);
                        self.expression(value)?;
                        self.op(0x13);
                        targets.push((i, self.jump(0x1b)));
                    } else {
                        default = Some(i);
                    }
                }
                let unmatched = self.jump(0x23);
                let mut places = Vec::new();
                for (_, body) in cases {
                    places.push(self.code.len());
                    self.list(body)?;
                }
                for (i, p) in targets {
                    self.patch(p, places[i])?;
                }
                self.patch(unmatched, default.map_or(self.code.len(), |i| places[i]))?;
                self.end_region(0)?;
                self.op(0xb);
            }
        }
        Ok(())
    }
}

pub(crate) fn compile(source: &str) -> Result<Vec<u8>> {
    if source.len() > crate::db::fields::MAX_FIELD {
        return Err("KS source exceeds DB4 field size".into());
    }
    if encoding_rs::WINDOWS_1251.encode(source).2 {
        return Err("KS 5.3: текст вне Windows-1251".into());
    }
    let ast = parser::parse_named(source, "Compile(KS)").map_err(|e| format!("KS: {e}"))?;
    let mut e = Emitter::default();
    let mut functions: Vec<(String, Vec<String>, Arc<Vec<Stmt>>, usize)> = Vec::new();
    // Source spans use UTF-8 offsets; native bytecode uses CP1251 offsets.
    // Build the mapping once, including spans emitted out of source order.
    e.source_positions = vec![0; source.len() + 1];
    for (n, (at, c)) in source.char_indices().enumerate() {
        e.source_positions[at] = n as u32;
        e.source_positions[at + c.len_utf8()] = n as u32 + 1;
    }
    for s in &ast {
        let (s, sync) = match s.unlocated() {
            Stmt::Synchronized(s) => (s.unlocated(), true),
            s => (s, false),
        };
        if let Stmt::Function(n, p, b) = s {
            e.string(if sync { 0x37 } else { 0x28 }, n)?;
            let at = e.code.len();
            e.code.extend(0u32.to_le_bytes());
            functions.push((n.clone(), p.clone(), b.clone(), at));
        }
    }
    e.op(0xb);
    let skip = e.jump(0x23);
    for (n, p, b, at) in functions {
        let target = u32::try_from(e.code.len()).map_err(|_| "KS program too large")?;
        e.code[at..at + 4].copy_from_slice(&target.to_le_bytes());
        e.function(Some(&n), &p, &b, false)?;
    }
    e.here(skip)?;
    e.list(&ast)?;
    e.op(0x25);
    e.op(0x27);
    e.op(0);
    if e.code.len() > crate::db::fields::MAX_FIELD {
        return Err("KS bytecode exceeds DB4 field size".into());
    }
    super::compiled::validate(&e.code)?;
    Ok(e.code)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_programs_execute_like_source() {
        let cases=["Output().PrintS(42);", "function f(a){return a*2;}Output().PrintS(f(21));", "var x=0;for(var i=0;i<5;i++){if(i==1)continue;if(i==4)break;x+=i;}Output().PrintS(x);", "var a=[1,2,3];for(var k in a)Output().PrintS(k,a[k]);", "try{throw 'x';}catch(e){Output().PrintS(e);}finally{Output().PrintS('f');}", "var o={x:3};with(o){Output().PrintS(x);}var f=function(a){return a+2;};Output().PrintS(f(3));", "var s='';switch(2){case 1:s+='a';case 2:s+='b';default:s+='c';}Output().PrintS(s);"];
        for s in cases {
            let expected = super::super::runtime::Runtime::new("/test")
                .run(&parser::parse(s).unwrap())
                .unwrap();
            let code = compile(s).unwrap();
            let actual = super::super::runtime::Runtime::new("/test")
                .run(&super::super::compiled::parse(&code).unwrap())
                .unwrap();
            assert_eq!(actual, expected, "{s}");
        }
    }
    #[test]
    fn long_cyrillic_template_has_complete_encoded_chunks() {
        let text = "Абв".repeat(30001);
        let code = compile(&format!("{{/{text}/}}")).unwrap();
        assert_eq!(
            super::super::runtime::Runtime::new("/test")
                .run(&super::super::compiled::parse(&code).unwrap())
                .unwrap(),
            text
        );
    }
    #[test]
    fn synchronized_anonymous_function_retains_receiver_and_cleanup() {
        let source="var o={x:4};o.f=synchronized function(a){if(a<0)throw 'x';return this.x+a;};try{o.f(-1);}catch(e){Output().PrintS(e);}Output().PrintS(o.f(3));";
        let code = compile(source).unwrap();
        let actual = super::super::runtime::Runtime::new("/test")
            .run(&super::super::compiled::parse(&code).unwrap())
            .unwrap();
        assert_eq!(actual, "x7");
    }
}
