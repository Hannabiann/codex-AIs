//! Native KS KJSON data conversion. This is not JavaScript JSON.
use super::*;

/// KJSON.parse consumes one value, converts malformed input to null and may
/// retain a partially read array. It must never evaluate input as KS code.
/// The bool accompanies the value because a failed native array still exists,
/// whereas an object is published only after its closing brace was read.
pub(super) fn parse(source: &str) -> Result<Value, String> {
    #[derive(PartialEq)]
    enum Kind { Object, EndObject, Array, EndArray, String, Number, True, False, Null, Comma, Colon, Comment, Other }
    struct Token<'a> { kind: Kind, text: &'a [u8], valid: bool }
    struct Parser<'a> { s: &'a [u8], at: usize }
    impl<'a> Parser<'a> {
        fn ws(&mut self) {
            while self.s.get(self.at).is_some_and(|b| matches!(b, b' ' | b'\r' | b'\n' | b'\t')) { self.at += 1; }
        }
        fn token(&mut self) -> Token<'a> {
            self.ws();
            let start = self.at;
            let Some(&b) = self.s.get(self.at) else { return Token { kind: Kind::Other, text: &[], valid: false }; };
            self.at += 1;
            let mut valid = true;
            let kind = match b {
                b'{' => Kind::Object, b'}' => Kind::EndObject,
                b'[' => Kind::Array, b']' => Kind::EndArray,
                b',' => Kind::Comma, b':' => Kind::Colon,
                b'"' => {
                    valid = false;
                    while let Some(&c) = self.s.get(self.at) {
                        self.at += 1;
                        if c == b'"' { valid = true; break; }
                        if c == b'\\' && self.at < self.s.len() { self.at += 1; }
                    }
                    Kind::String
                }
                b'-' | b'+' | b'0'..=b'9' => {
                    while self.s.get(self.at).is_some_and(|b| matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')) { self.at += 1; }
                    Kind::Number
                }
                b't' | b'f' | b'n' => {
                    let (rest, kind): (&[u8], _) = match b { b't' => (b"rue", Kind::True), b'f' => (b"alse", Kind::False), _ => (b"ull", Kind::Null) };
                    if self.s[self.at..].starts_with(rest) { self.at += rest.len(); kind }
                    else { valid = false; Kind::Other }
                }
                b'/' if self.s.get(self.at) == Some(&b'/') => {
                    self.at += 1;
                    while self.s.get(self.at).is_some_and(|b| !matches!(b, b'\r' | b'\n')) { self.at += 1; }
                    Kind::Comment
                }
                b'/' if self.s.get(self.at) == Some(&b'*') => {
                    self.at += 1;
                    valid = false;
                    while self.at + 1 < self.s.len() {
                        if &self.s[self.at..self.at + 2] == b"*/" { self.at += 2; valid = true; break; }
                        self.at += 1;
                    }
                    Kind::Comment
                }
                _ => { valid = false; Kind::Other }
            };
            Token { kind, text: &self.s[start..self.at], valid }
        }
        fn separator(&mut self) -> Token<'a> {
            loop { let t = self.token(); if t.kind != Kind::Comment || !t.valid { return t; } }
        }
        fn string(t: &Token<'_>) -> Option<String> {
            if !t.valid { return None; }
            let s = &t.text[1..t.text.len() - 1];
            let mut at = 0;
            let mut out = Vec::with_capacity(s.len());
            fn hex(s: &[u8], at: &mut usize) -> Option<u32> {
                let bytes = s.get(*at..*at + 4)?;
                let mut n = 0;
                for &b in bytes { n = n * 16 + (b as char).to_digit(16)?; }
                *at += 4; Some(n)
            }
            while let Some(&b) = s.get(at) {
                at += 1;
                if b != b'\\' { out.push(b); continue; }
                let &escaped = s.get(at)?; at += 1;
                match escaped {
                    b'"' | b'\\' | b'/' => out.push(escaped),
                    b'b' => out.push(8), b'f' => out.push(12), b'n' => out.push(10), b'r' => out.push(13), b't' => out.push(9),
                    b'u' => {
                        let mut cp = hex(s, &mut at)?;
                        if (0xd800..=0xdbff).contains(&cp) {
                            if s.get(at..at + 2)? != b"\\u" { return None; }
                            at += 2;
                            cp = 0x10000 + ((cp & 0x3ff) << 10) + (hex(s, &mut at)? & 0x3ff);
                        }
                        // Native emits UTF-8 bytes into an ANSI KS string, even
                        // for an isolated low surrogate; NUL append is a no-op.
                        match cp {
                            0 => {},
                            1..=0x7f => out.push(cp as u8),
                            0x80..=0x7ff => out.extend_from_slice(&[(0xc0 | (cp >> 6)) as u8, (0x80 | (cp & 63)) as u8]),
                            0x800..=0xffff => out.extend_from_slice(&[(0xe0 | (cp >> 12)) as u8, (0x80 | ((cp >> 6) & 63)) as u8, (0x80 | (cp & 63)) as u8]),
                            _ => out.extend_from_slice(&[(0xf0 | (cp >> 18)) as u8, (0x80 | ((cp >> 12) & 63)) as u8, (0x80 | ((cp >> 6) & 63)) as u8, (0x80 | (cp & 63)) as u8]),
                        }
                    }
                    _ => return None,
                }
            }
            Some(crate::db::decode(&out))
        }
        fn number(bytes: &[u8]) -> Option<Value> {
            let s = std::str::from_utf8(bytes).ok()?;
            let magnitude = s.strip_prefix('-').unwrap_or(s);
            if !s.contains(['.', 'e', 'E', '+']) && !magnitude.contains('-') {
                let n = if magnitude.is_empty() { Some(0) } else { magnitude.parse::<i64>().ok() };
                if let Some(n) = n { return Some(Value::integer(if s.starts_with('-') { -n } else { n })); }
            }
            // Legacy sscanf("%lf") accepts a valid leading number, including
            // an incomplete exponent. Scan once; do not retry every prefix.
            let mut at = usize::from(bytes.first().is_some_and(|b| matches!(b, b'+' | b'-')));
            let mut digits = 0;
            while bytes.get(at).is_some_and(u8::is_ascii_digit) { at += 1; digits += 1; }
            if bytes.get(at) == Some(&b'.') {
                at += 1;
                while bytes.get(at).is_some_and(u8::is_ascii_digit) { at += 1; digits += 1; }
            }
            if digits == 0 { return None; }
            let end = at;
            if bytes.get(at).is_some_and(|b| matches!(b, b'e' | b'E')) {
                at += 1;
                if bytes.get(at).is_some_and(|b| matches!(b, b'+' | b'-')) { at += 1; }
                let start = at;
                while bytes.get(at).is_some_and(u8::is_ascii_digit) { at += 1; }
                if at == start { at = end; }
            }
            s[..at].parse::<f64>().ok().map(Value::real)
        }
        fn value(&mut self, depth: usize) -> Result<(Value, bool), String> {
            crate::execution::check()?;
            if depth >= 128 { return Err("KJSON.parse nesting limit".into()); }
            let t = self.token();
            Ok(match t.kind {
                Kind::String => match Self::string(&t) {
                    None => (Value::Null, false),
                    Some(s) => {
                        let millis = s.strip_prefix(r"\/Date(").and_then(|s| s.strip_suffix(r")\/"))
                            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                            .and_then(|s| if s.is_empty() { Some(0.0) } else { s.parse::<f64>().ok() }).filter(|n| n.is_finite());
                        (if let Some(millis) = millis { Value::Date(super::super::date::Date::from_millis(millis).handle()) } else { Value::String(s.into()) }, true)
                    }
                },
                Kind::Number => Self::number(t.text).map(|v| (v, true)).unwrap_or((Value::Null, false)),
                Kind::True => (Value::Bool(true), true), Kind::False => (Value::Bool(false), true),
                Kind::Array => {
                    let mut fields = HashMap::new(); let mut len = 0;
                    self.ws();
                    let valid = if self.s.get(self.at) == Some(&b']') { self.at += 1; true } else {
                        loop {
                            if len >= 1_000_000 { return Err("KJSON.parse array length limit".into()); }
                            let (v, valid) = self.value(depth + 1)?;
                            fields.insert(len.to_string(), v); len += 1;
                            if !valid { break false; }
                            let t = self.separator();
                            if t.kind == Kind::EndArray { break true; }
                            if t.kind != Kind::Comma { break false; }
                        }
                    };
                    fields.insert("length".into(), Value::integer(len));
                    (Value::Array(Rc::new(RefCell::new(fields))), valid)
                }
                Kind::Object => {
                    let mut fields = object_slots::empty();
                    let mut first = true;
                    let mut t = self.separator();
                    let valid = loop {
                        if t.kind == Kind::EndObject && first { break true; }
                        if t.kind != Kind::String { break false; }
                        let Some(key) = Self::string(&t) else { break false; };
                        if self.token().kind != Kind::Colon { break false; }
                        let (v, valid) = self.value(depth + 1)?;
                        if !valid { break false; }
                        first = false;
                        let mut key = key;
                        if let Some(end) = key.find('\0') { key.truncate(end); }
                        object_slots::insert(&mut fields, key, v);
                        t = self.separator();
                        if t.kind == Kind::EndObject { break true; }
                        if t.kind != Kind::Comma { break false; }
                        t = self.token();
                    };
                    if valid {
                        // Optional probes must not manufacture registration fields.
                        fields.insert("\0json".into(), Value::Bool(true));
                        (Value::Object(Rc::new(RefCell::new(fields))), true)
                    } else { (Value::Null, false) }
                }
                _ => (Value::Null, true),
            })
        }
    }
    if source.len() > 16 * 1024 * 1024 { return Err("KJSON.parse input limit".into()); }
    let source = source.split('\0').next().unwrap_or_default();
    let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(source);
    if bad { return Err("KJSON.parse input cannot be encoded as Windows-1251".into()); }
    Parser { s: &bytes, at: 0 }.value(0).map(|(v, _)| v)
}

/// KJSON is the native KS serializer, not JSON.stringify from JavaScript.
/// Its third argument is indentation width. The verified scalar second
/// arguments do not affect the native output; JS replacers are not implied.
pub(super) fn stringify(values: &[Value]) -> Result<String, Fault> {
    use std::fmt::Write;
    const MAX_OUTPUT: usize = 16 * 1024 * 1024;
    let width = values.get(2).map(boxed_scalar::host_integer).transpose()?.unwrap_or(1);
    // Bound formatting sizes before allocating output. Keep cancellation,
    // cycle and output checks on every recursion.
    if !(0..=MAX_OUTPUT as i64).contains(&width) {
        return Err(Fault::api(7002, "Invalid KJSON indentation"));
    }
    struct Writer {
        out: String,
        parents: Vec<usize>,
        width: usize,
    }
    impl Writer {
        fn check(&self) -> Result<(), Fault> {
            crate::execution::check()?;
            if self.out.len() > MAX_OUTPUT { return Err("KJSON.stringify output limit".into()); }
            Ok(())
        }
        fn indent(&mut self, count: usize) -> Result<(), Fault> {
            if self.out.len().checked_add(count).filter(|n| *n <= MAX_OUTPUT).is_none() {
                return Err("KJSON.stringify output limit".into());
            }
            self.out.extend(std::iter::repeat_n(' ', count));
            Ok(())
        }
        fn quote(&mut self, text: &str) -> Result<(), Fault> {
            self.out.push('"');
            for (i, ch) in text.chars().enumerate() {
                if i % 1024 == 0 { self.check()?; }
                match ch {
                    '"' => self.out.push_str("\\\""),
                    '\\' => self.out.push_str("\\\\"),
                    '/' => self.out.push_str("\\/"),
                    '\n' => self.out.push_str("\\n"),
                    ch if ch < ' ' || matches!(ch, '\u{2028}' | '\u{2029}') => {
                        write!(self.out, "\\u{:04X}", ch as u32).unwrap();
                    }
                    ch => self.out.push(ch),
                }
            }
            self.out.push('"');
            self.check()
        }
        fn write(&mut self, value: &Value) -> Result<(), Fault> {
            self.check()?;
            if self.parents.len() >= 128 { return Err("KJSON.stringify nesting limit".into()); }
            match value {
                Value::Scalar(n) if matches!(**n, boxed_scalar::Scalar::NotANumber) => return Err(boxed_scalar::mismatch()),
                Value::Scalar(_) => self.out.push_str("{}"),
                Value::Null => self.out.push_str("null"),
                Value::Bool(b) => self.out.push_str(if *b { "true" } else { "false" }),
                Value::Number(Number::Integer(n)) => write!(self.out, "{}", *n as u64).unwrap(),
                Value::Number(Number::Real(n)) => {
                    // Legacy CRT %.16f. Non-finite tokens are native KS output,
                    // not valid JSON numbers; do not silently replace by null.
                    if n.is_nan() { self.out.push_str("-1.#IND000000000000"); }
                    else if n.is_infinite() {
                        self.out.push_str(if n.is_sign_negative() { "-1.#INF000000000000" } else { "1.#INF000000000000" });
                    } else if n.abs() >= 1e17 {
                        // The legacy CRT retains 17 significant decimal digits
                        // and pads the remaining integer places with zeroes.
                        // Avoid its fixed-size output buffer (huge reals crash
                        // kodweb), while retaining the observed decimal output.
                        let scientific = format!("{:.16e}", n.abs());
                        let (mantissa, exponent) = scientific.split_once('e').unwrap();
                        let digits = mantissa.replace('.', "");
                        if n.is_sign_negative() { self.out.push('-'); }
                        self.out.push_str(&digits);
                        let exponent: usize = exponent.parse().unwrap();
                        self.out.extend(std::iter::repeat_n('0', exponent + 1 - digits.len()));
                        self.out.push_str(".0000000000000000");
                    } else { write!(self.out, "{n:.16}").unwrap(); }
                }
                Value::Decimal(n) => self.out.push_str(&n.ks_text()),
                Value::Date(d) => {
                    self.out.push_str(r#""\\/Date("#);
                    // KJSON rounds to the nearest millisecond, with ties away
                    // from zero. Keep the fractional OLE value for Date.getTime().
                    write!(self.out, "{}", d.borrow().millis.round() as i64).unwrap();
                    self.out.push_str(r#")\\/""#);
                }
                Value::String(s) => self.quote(&s.borrow())?,
                Value::Document(_, _, _) | Value::TempDocument(_) | Value::EditDocument(_) => self.out.push_str("{}"),
                Value::Native(name) if matches!(name.as_str(), "Array" | "Object" | "String" | "Number" | "Boolean") => self.out.push_str("{}"),
                Value::Array(map) | Value::OleArray(map) | Value::Object(map) | Value::ReadOnlyObject(map) => {
                    let identity = Rc::as_ptr(map) as usize;
                    if self.parents.contains(&identity) { return Err("KJSON.stringify circular reference".into()); }
                    shared_graph::refresh(map)?;
                    self.parents.push(identity);
                    let fields = map.borrow();
                    if matches!(value, Value::Array(_) | Value::OleArray(_)) {
                        let length = fields.get("length").map(Value::number).transpose()?.unwrap_or(0.0);
                        if !length.is_finite() || length < 0.0 || length.fract() != 0.0 || length > 1_000_000.0 {
                            return Err("KJSON.stringify array length".into());
                        }
                        self.out.push('[');
                        for i in 0..length as usize {
                            if i != 0 { self.out.push(','); }
                            self.write(fields.get(&i.to_string()).unwrap_or(&Value::Null))?;
                        }
                        self.out.push(']');
                    } else {
                        // Native names use the legacy code-page byte order.
                        // Cache the encoded sort key instead of encoding in
                        // every comparison (notably the Cyrillic ё/А pair).
                        let mut keys = fields.keys().filter(|k| !k.starts_with('\0') && !matches!(k.as_str(), "constructor" | "prototype" | "valueOf"))
                            .map(|k| (encoding_rs::WINDOWS_1251.encode(k).0.into_owned(), k)).collect::<Vec<_>>();
                        keys.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
                        let indent = self.parents.len().checked_mul(self.width).ok_or("KJSON.stringify indentation overflow")?;
                        self.out.push('{');
                        for (i, (_, key)) in keys.iter().enumerate() {
                            if i != 0 { self.out.push(','); }
                            if self.width != 0 {
                                self.out.push('\n');
                                self.indent(indent)?;
                            }
                            // Native emits member names literally; unlike
                            // string values it does not apply JSON escapes.
                            self.out.push('"');
                            self.out.push_str(key);
                            self.out.push_str("\":");
                            self.write(&fields[*key])?;
                        }
                        if !keys.is_empty() && self.width != 0 {
                            self.out.push('\n');
                            self.indent(indent.saturating_sub(1))?;
                        }
                        self.out.push('}');
                    }
                    self.parents.pop();
                }
                Value::StoredField(_) | Value::Definition(_) | Value::RegistryKey(_) | Value::RegistryValue(_) => return Err(boxed_scalar::mismatch()),
                Value::Native(name) if matches!(name.as_str(), "Math" | "KJSON") => return Err(boxed_scalar::mismatch()),
                _ => return Err("KJSON.stringify unsupported value type".into()),
            }
            self.check()
        }
    }
    let mut writer = Writer { out: String::new(), parents: Vec::new(), width: width as usize };
    writer.write(values.first().unwrap_or(&Value::Null))?;
    Ok(writer.out)
}
