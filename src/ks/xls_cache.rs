//! Evaluate the side-effect-free BIFF8 expressions used for report controls.
//! Never run macros, follow external references or use an old formula cache
//! as an input. An unsupported or unresolved expression stays Excel's job.
use super::{u16at, u32at, Record, SharedString, LIMIT};
use std::{cmp::Ordering, collections::HashMap, rc::Rc};

type Key = (usize, u16, u16);
const MAX_TEXT: usize = 4000;
const MAX_VISITS: usize = 2_000_000;
const MAX_DEPTH: usize = 64;
#[derive(Clone, Copy)]
struct Area {
    first: Key,
    last: Key,
}

#[derive(Clone)]
enum Value {
    Blank,
    Num(f64),
    Text(Rc<str>),
    Bool(bool),
    Error(u8),
    Range(Area),
    Pending,
}
use Value::*;

// Formatting a numeric operand in a concatenation uses 15 significant
// decimal digits. Leave the stored cell and arithmetic operands untouched.
fn display_number(n: f64) -> String {
    if n == 0.0 { return "0".into(); }
    if n.fract() == 0.0 && n.abs() < 1e15 {return n.to_string();}
    let decimal = format!("{:.14e}", n.abs());
    let (mantissa, exp) = decimal.split_once('e').unwrap();
    let digits = mantissa.replace('.', "");
    let digits = digits.trim_end_matches('0');
    let point = exp.parse::<i32>().unwrap() + 1;
    let mut out = if n < 0.0 { String::from("-") } else { String::new() };
    if point <= 0 {
        out.push_str("0,");
        out.push_str(&"0".repeat((-point) as usize));
        out.push_str(digits);
    } else if (point as usize) < digits.len() {
        let (int, frac) = digits.split_at(point as usize);
        out.push_str(int);
        out.push(',');
        out.push_str(frac);
    } else {
        out.push_str(digits);
        out.push_str(&"0".repeat(point as usize - digits.len()));
    }
    out
}

impl Value {
    fn number(&self) -> Option<f64> {
        match self {
            Num(n) => Some(*n),
            Bool(b) => Some(u8::from(*b) as f64),
            Blank => Some(0.0),
            _ => None,
        }
    }
    fn text(&self) -> Option<String> {
        match self {
            Blank => Some(String::new()),
            Text(t) => Some(t.to_string()),
            // Russian Excel uses a decimal comma in the *text* of a
            // control message. Numeric cells remain binary doubles/RKs.
            Num(n) if n.is_finite() => Some(display_number(*n)),
            _ => None,
        }
    }
    fn compare(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Text(a), Text(b)) => Some(a.to_uppercase().cmp(&b.to_uppercase())),
            (Text(a), Blank) => Some(a.as_ref().cmp("")),
            (Blank, Text(b)) => Some("".cmp(b.as_ref())),
            (Text(_), Num(_)) | (Bool(_), Num(_) | Text(_)) => Some(Ordering::Greater),
            (Num(_), Text(_) | Bool(_)) | (Text(_), Bool(_)) => Some(Ordering::Less),
            _ => self.number()?.partial_cmp(&other.number()?),
        }
    }
    fn binary(self, op: u8, b: Self) -> Option<Self> {
        if matches!(self, Error(_)) {
            return Some(self);
        }
        if matches!(b, Error(_)) {
            return Some(b);
        }
        if (9..=14).contains(&op) {
            let ord = self.compare(&b)?;
            return Some(Bool(match op {
                9 => ord.is_lt(),
                10 => ord.is_le(),
                11 => ord.is_eq(),
                12 => ord.is_ge(),
                13 => ord.is_gt(),
                _ => !ord.is_eq(),
            }));
        }
        if op == 8 {
            return concat(&[self, b]);
        }
        // Arithmetic coerces integer-looking headings stored as text. A
        // comparison still distinguishes text from numeric operands.
        let arithmetic = |v: &Self| match v {
            Text(s) => s.trim().parse::<i64>().ok().map(|n| n as f64),
            _ => v.number(),
        };
        let (x, y) = (arithmetic(&self)?, arithmetic(&b)?);
        let n = match op {
            3 => x + y,
            4 => x - y,
            5 => x * y,
            6 if y == 0.0 => return Some(Error(7)),
            6 => x / y,
            _ => return None,
        };
        n.is_finite().then_some(Num(n))
    }
}
fn concat(args: &[Value]) -> Option<Value> {
    let mut out = String::new();
    for a in args {
        if let Error(_) = a {
            return Some(a.clone());
        }
        out.push_str(&a.text()?);
        if out.len() > MAX_TEXT * 3 {
            return None;
        }
    }
    Some(Text(out.into()))
}
fn rk(n: u32) -> Value {
    let v = if n & 2 != 0 {
        ((n as i32) >> 2) as f64
    } else {
        f64::from_bits(((n & !3) as u64) << 32)
    };
    Num(if n & 1 != 0 { v / 100.0 } else { v })
}
fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, t) = b.split_at_checked(n)?;
    *b = t;
    Some(a)
}
fn byte(b: &mut &[u8]) -> Option<u8> {
    Some(take(b, 1)?[0])
}
fn word(b: &mut &[u8]) -> Option<u16> {
    u16at(take(b, 2)?, 0).ok()
}
fn text(b: &mut &[u8], n: usize) -> Option<Value> {
    if n > MAX_TEXT {
        return None;
    }
    let wide = byte(b)? & 1 != 0;
    let s = if wide {
        let v: Vec<_> = take(b, 2 * n)?
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        String::from_utf16(&v).ok()?
    } else {
        take(b, n)?.iter().copied().map(char::from).collect()
    };
    Some(Text(s.into()))
}
fn key(sheet: usize, b: &[u8]) -> Option<Key> {
    Some((sheet, u16at(b, 0).ok()?, u16at(b, 2).ok()?))
}
fn coord(origin: Key, sheet: usize, r: u16, c: u16, relative: bool) -> Key {
    let row = if relative && c & 0x8000 != 0 {
        r.wrapping_add(origin.1)
    } else {
        r
    };
    let col = if relative && c & 0x4000 != 0 {
        c.wrapping_add(origin.2)
    } else {
        c
    };
    (sheet, row, col & 255)
}

struct Book<'a> {
    cells: HashMap<Key, Value>,
    formulas: Vec<(usize, Key, &'a [u8])>,
    shared: HashMap<Key, (Key, &'a [u8])>,
    names: Vec<Option<&'a [u8]>>,
    sheets: Vec<Option<usize>>,
    today: Option<f64>,
    visits: usize,
    blocked_on: Option<Key>,
}
impl<'a> Book<'a> {
    fn read(rs: &'a [Record], sst: &[SharedString]) -> Option<Self> {
        let mut book = Self {
            cells: HashMap::new(),
            formulas: vec![],
            shared: HashMap::new(),
            names: vec![],
            sheets: vec![],
            today: crate::ks::date::Date::now().ok().map(|d| d.ole().floor()),
            visits: MAX_VISITS,
            blocked_on: None,
        };
        let mut bounds = HashMap::new();
        let mut books = vec![];
        let mut sheet = None;
        let mut strings = HashMap::new();
        for (i, r) in rs.iter().enumerate() {
            let d = r.data.as_slice();
            match r.kind {
                0x85 => {
                    bounds.insert(u32at(d, 0).ok()? as usize, bounds.len());
                }
                0x809 => sheet = bounds.get(&r.old).copied(),
                0x0a => sheet = None,
                0x22 if u16at(d, 0).ok()? == 1 => book.today = book.today.map(|n| n - 1462.0),
                0x1ae => books.push(d.len() == 4 && u16at(d, 2).ok()? == 0x401),
                0x17 => {
                    for link in d.get(2..)?.chunks_exact(6) {
                        let same = books.get(u16at(link, 0).ok()? as usize) == Some(&true);
                        let first = u16at(link, 2).ok()?;
                        book.sheets.push(
                            (same && first < 0xfffe && first == u16at(link, 4).ok()?)
                                .then_some(first as usize),
                        );
                    }
                }
                0x18 => {
                    let def = || {
                        let n = usize::from(*d.get(3)?);
                        let pos = 15 + n * (1 + usize::from(d.get(14)? & 1));
                        d.get(pos..pos + u16at(d, 4).ok()? as usize)
                    };
                    book.names.push(def());
                }
                _ => {}
            }
            let Some(s) = sheet else { continue };
            match r.kind {
                0x4bc => {
                    let start = (s, u16at(d, 0).ok()?, u16::from(*d.get(4)?));
                    let end = (s, u16at(d, 2).ok()?, u16::from(*d.get(5)?));
                    book.shared
                        .insert(start, (end, d.get(10..10 + u16at(d, 8).ok()? as usize)?));
                }
                0xbd => {
                    let (s, row, col) = key(s, d)?;
                    if d.len() < 18
                        || (d.len() - 6) % 6 != 0
                        || (d.len() - 6) / 6 + usize::from(col) > 256
                    {
                        return None;
                    }
                    for (n, item) in d
                        .get(4..d.len().checked_sub(2)?)?
                        .chunks_exact(6)
                        .enumerate()
                    {
                        book.cells.insert(
                            (s, row, col.checked_add(n as u16)?),
                            rk(u32at(item, 2).ok()?),
                        );
                    }
                }
                0xfd | 0x204 | 0x205 | 0x203 | 0x27e | 6 => {
                    let k = key(s, d)?;
                    let value = match r.kind {
                        0xfd => {
                            let id = u32at(d, 6).ok()? as usize;
                            let val = sst.get(id)?;
                            if val.text.len() > MAX_TEXT * 3 {
                                Pending
                            } else {
                                Text(
                                    strings
                                        .entry(id)
                                        .or_insert_with(|| Rc::<str>::from(val.text.as_str()))
                                        .clone(),
                                )
                            }
                        }
                        0x204 => {
                            text(&mut d.get(8..)?, u16at(d, 6).ok()? as usize).unwrap_or(Pending)
                        }
                        0x205 => {
                            if *d.get(7)? == 0 {
                                Bool(d[6] != 0)
                            } else {
                                Error(d[6])
                            }
                        }
                        0x203 => Num(f64::from_le_bytes(d.get(6..14)?.try_into().ok()?)),
                        0x27e => rk(u32at(d, 6).ok()?),
                        _ => {
                            book.formulas.push((
                                i,
                                k,
                                d.get(22..22 + u16at(d, 20).ok()? as usize)?,
                            ));
                            Pending
                        }
                    };
                    book.cells.insert(k, value);
                }
                _ => {}
            }
        }
        // The global reference table may precede the sheet directory.
        for id in &mut book.sheets {
            if id.is_some_and(|s| s >= bounds.len()) {
                *id = None;
            }
        }
        Some(book)
    }

    fn cell(&mut self, k: Key) -> Option<Value> {
        self.visits = self.visits.checked_sub(1)?;
        match self.cells.get(&k) {
            Some(Pending) => {
                self.blocked_on = Some(k);
                None
            }
            Some(v) => Some(v.clone()),
            None => Some(Blank),
        }
    }
    fn aggregate(&mut self, args: &[Value], criterion: Option<&str>) -> Option<Value> {
        let mut result = 0.0;
        for arg in args {
            match arg {
                Range(a) => {
                    for row in a.first.1..=a.last.1 {
                        for col in a.first.2..=a.last.2 {
                            let v = self.cell((a.first.0, row, col))?;
                            if let Some(match_text) = criterion {
                                if matches!(v,Text(ref t) if t.to_uppercase()==match_text) {
                                    result += 1.0
                                }
                            } else {
                                match v {
                                    Num(n) => result += n,
                                    Error(_) => return Some(v),
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                Error(_) => return Some(arg.clone()),
                _ => result += arg.number()?,
            }
        }
        result.is_finite().then_some(Num(result))
    }

    fn function(&mut self, code: u16, args: &[Value]) -> Option<Value> {
        match (code, args) {
            (1, [condition, on_yes, on_no]) => {
                if matches!(condition, Error(_)) {
                    return Some(condition.clone());
                }
                Some(
                    if condition.number()? != 0.0 {
                        on_yes
                    } else {
                        on_no
                    }
                    .clone(),
                )
            }
            (4, _) => self.aggregate(args, None),
            (36 | 37, _) => {
                let mut value = code == 36;
                for a in args {
                    if matches!(a, Error(_)) {
                        return Some(a.clone());
                    }
                    if code == 36 {
                        value &= a.number()? != 0.0
                    } else {
                        value |= a.number()? != 0.0
                    }
                }
                Some(Bool(value))
            }
            (102, [needle, Range(area), column, approx]) if approx.number()? == 0.0 => {
                let n = column.number()?;
                if n.fract() != 0.0 || !(1.0..=256.0).contains(&n) {
                    return None;
                }
                let col = area.first.2 + (n as u16) - 1;
                if col > area.last.2 || matches!(needle,Text(t) if t.contains(['*','?','~'])) {
                    return None;
                }
                for row in area.first.1..=area.last.1 {
                    let v = self.cell((area.first.0, row, area.first.2))?;
                    if !matches!(v, Blank | Error(_)) && needle.compare(&v)?.is_eq() {
                        return self.cell((area.first.0, row, col));
                    }
                }
                Some(Error(42))
            }
            (221, []) => self.today.map(Num),
            (336, _) => concat(args),
            (346, [Range(_), Text(s)])
                if !s.is_empty()
                    && !s.contains(['*', '?', '~', '<', '>', '='])
                    && s.parse::<f64>().is_err() =>
            {
                self.aggregate(&args[..1], Some(&s.to_uppercase()))
            }
            _ => None,
        }
    }

    fn reference(&self, k: Key, kind: u8, b: &mut &[u8], shared: bool) -> Option<Area> {
        let sheet = if matches!(kind, 0x3a | 0x3b) {
            self.sheets.get(word(b)? as usize).copied().flatten()?
        } else {
            k.0
        };
        let area = matches!(kind, 0x25 | 0x2d | 0x3b);
        let relative = matches!(kind, 0x2c | 0x2d);
        if relative && !shared {
            return None;
        }
        let row = word(b)?;
        let end = if area { word(b)? } else { row };
        let col = word(b)?;
        let last = if area { word(b)? } else { col };
        let first = coord(k, sheet, row, col, relative);
        let last = coord(k, sheet, end, last, relative);
        (first.1 <= last.1 && first.2 <= last.2).then_some(Area { first, last })
    }

    fn evaluate(&mut self, k: Key, mut code: &'a [u8]) -> Option<Value> {
        let shared = code.first() == Some(&1);
        if shared {
            let origin = (k.0, u16at(code, 1).ok()?, u16at(code, 3).ok()?);
            let &(end, definition) = self.shared.get(&origin)?;
            if !(origin.1..=end.1).contains(&k.1) || !(origin.2..=end.2).contains(&k.2) {
                return None;
            }
            code = definition;
        }
        let mut stack: Vec<Value> = Vec::new();
        while !code.is_empty() {
            self.visits = self.visits.checked_sub(1)?;
            let raw = byte(&mut code)?;
            let op = if raw >= 0x20 { (raw & 31) | 0x20 } else { raw };
            let v = match op {
                0x03..=0x06 | 0x08..=0x0e => {
                    let b = stack.pop()?;
                    stack.pop()?.binary(op, b)?
                }
                0x15 => continue,
                0x17 => {
                    let n = byte(&mut code)?;
                    text(&mut code, n as usize)?
                }
                0x19 => {
                    // AttrIf/Skip optimize control flow. Operands are pure,
                    // so compute both branches and let IF pick the result.
                    let attr = byte(&mut code)?;
                    word(&mut code)?;
                    match attr {
                        1 | 2 | 8 | 0x40 | 0x41 => continue,
                        0x10 => self.aggregate(&[stack.pop()?], None)?,
                        _ => return None,
                    }
                }
                0x1c => Error(byte(&mut code)?),
                0x1d => Bool(byte(&mut code)? != 0),
                0x1e => Num(f64::from(word(&mut code)?)),
                0x1f => Num(f64::from_le_bytes(take(&mut code, 8)?.try_into().ok()?)),
                0x21 | 0x22 => {
                    let n = if op == 0x22 {
                        Some(byte(&mut code)? as usize)
                    } else {
                        None
                    };
                    let function = word(&mut code)?;
                    let argc = match (n, function) {
                        (Some(n), _) => n,
                        (None, 221) => 0,
                        (None, 346) => 2,
                        _ => return None,
                    };
                    let at = stack.len().checked_sub(argc)?;
                    let result = self.function(function, &stack[at..])?;
                    stack.truncate(at);
                    result
                }
                0x23 => {
                    let id = u32at(take(&mut code, 4)?, 0).ok()?.checked_sub(1)?;
                    let mut def = self.names.get(id as usize).copied().flatten()?;
                    if byte(&mut def)? != 0x3b {
                        return None;
                    }
                    let a = self.reference(k, 0x3b, &mut def, false)?;
                    if !def.is_empty() {
                        return None;
                    }
                    Range(a)
                }
                0x24 | 0x25 | 0x2c | 0x2d | 0x3a | 0x3b => {
                    let a = self.reference(k, op, &mut code, shared)?;
                    if raw & 0x60 == 0x20 && matches!(op, 0x25 | 0x2d | 0x3b) {
                        Range(a)
                    } else if a.first == a.last {
                        self.cell(a.first)?
                    } else {
                        return None;
                    }
                }
                _ => return None,
            };
            if stack.len() >= MAX_DEPTH {
                return None;
            }
            stack.push(v);
        }
        if stack.len() != 1 {
            return None;
        }
        match stack.pop()? {
            Blank => Some(Num(0.0)),
            Range(_) | Pending => None,
            v => Some(v),
        }
    }

    fn results(mut self) -> HashMap<usize, Value> {
        let mut results = HashMap::new();
        // FIFO also prevents repeated rescans of large ranges (e.g. COUNTIF
        // over all controls) while their individual rows are still pending.
        let mut ready = std::collections::VecDeque::from(std::mem::take(&mut self.formulas));
        let mut waiting = HashMap::<Key, Vec<_>>::new();
        let mut left = LIMIT;
        // A control can reference later sheets through a chain of formulas.
        // Wake a formula only when its missing input is available. Cycles
        // and unsupported dependencies stay unresolved, without recursion.
        while let Some((index, k, code)) = ready.pop_front() {
            if self.visits == 0 {
                break;
            }
            self.blocked_on = None;
            let Some(v) = self.evaluate(k, code) else {
                if let Some(dep) = self.blocked_on {
                    waiting.entry(dep).or_default().push((index, k, code));
                }
                continue;
            };
            if let Text(s) = &v {
                let bytes = s.encode_utf16().count() * 2;
                if bytes > MAX_TEXT * 2 || bytes > left {
                    continue;
                }
                left -= bytes;
            }
            self.cells.insert(k, v.clone());
            results.insert(index, v);
            if let Some(dependents) = waiting.remove(&k) {
                ready.extend(dependents);
            }
        }
        results
    }
}

fn encode(v: &Value) -> Option<([u8; 8], Option<Record>)> {
    let mut cached = [0u8; 8];
    cached[6..].fill(255);
    let mut string = None;
    match v {
        Num(n) if n.is_finite() => cached = n.to_le_bytes(),
        Bool(b) => {
            cached[0] = 1;
            cached[2] = u8::from(*b)
        }
        Error(e) => {
            cached[0] = 2;
            cached[2] = *e
        }
        Text(t) if t.is_empty() => cached[0] = 3,
        Text(t) => {
            let wide = t.chars().any(|ch| ch as u32 > 255);
            let mut data = (t.encode_utf16().count() as u16).to_le_bytes().to_vec();
            data.push(wide as u8);
            for unit in t.encode_utf16() {
                if wide {
                    data.extend_from_slice(&unit.to_le_bytes())
                } else {
                    data.push(unit as u8)
                }
            }
            string = Some(Record {
                old: usize::MAX,
                at: 0,
                kind: 0x207,
                data,
            });
        }
        _ => return None,
    }
    Some((cached, string))
}

pub(super) fn refresh(rs: &mut Vec<Record>, sst: &[SharedString]) {
    if !rs.iter().any(|r| r.kind == 6) {
        return;
    }
    let results = Book::read(rs, sst).map(Book::results).unwrap_or_default();
    let mut out = Vec::with_capacity(rs.len());
    let mut input = rs.drain(..).enumerate().peekable();
    while let Some((i, mut record)) = input.next() {
        if record.kind != 6 || record.data.len() < 22 {
            out.push(record);
            continue;
        }
        // Never show a result left by the author of the template for an
        // expression we could not evaluate. Excel can recalculate it later.
        let (cached, string) = results
            .get(&i)
            .and_then(encode)
            .unwrap_or(([3, 0, 0, 0, 0, 0, 255, 255], None));
        record.data[6..14].copy_from_slice(&cached);
        out.push(record);
        // Shared, array and table definitions follow the anchor Formula
        // and precede its optional String.
        if input
            .peek()
            .is_some_and(|(_, r)| matches!(r.kind, 0x4bc | 0x221 | 0x236))
        {
            out.push(input.next().unwrap().1);
            while input.peek().is_some_and(|(_, r)| r.kind == 0x3c) {
                out.push(input.next().unwrap().1);
            }
        }
        if input.peek().is_some_and(|(_, r)| r.kind == 0x207) {
            input.next();
            while input.peek().is_some_and(|(_, r)| r.kind == 0x3c) {
                input.next();
            }
        }
        out.extend(string);
    }
    drop(input);
    *rs = out;
}
