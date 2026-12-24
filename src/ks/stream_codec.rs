//! KS stream persistence: typed values inside arrays and object fields.
//! This format is distinct from both KJSON and the DB4 record format.
use super::*;
use std::collections::HashSet;

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ITEMS: usize = 1_000_000;
const MAX_DEPTH: usize = 64;
const LINE_ART: &[u8; 16] = b" ---|+++|+++|+++";

// The text renderer substitutes the DOS line-art slots on HTTP output
// and on explicitly encoded VirtualText streams. Raw bytes, unlabelled
// streams and typed object serialization bypass this conversion.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum TextEncoding {
    Raw,
    Windows1251,
    Koi8R,
}

impl TextEncoding {
    pub(super) fn for_stream(stream: &InputStream) -> Self {
        if stream.borrow().virtual_text {
            if let Some(Value::String(name)) = stream.properties.borrow().get("CharSet") {
                return match name.borrow().as_str() {
                    "windows-1251" => Self::Windows1251,
                    "koi8-r" => Self::Koi8R,
                    _ => Self::Raw,
                };
            }
        }
        Self::Raw
    }

    pub(super) fn apply(self, data: &mut [u8]) {
        match self {
            Self::Raw => {}
            Self::Windows1251 => {
                for byte in data {
                    if (0x80..=0x8f).contains(byte) {
                        *byte = LINE_ART[usize::from(*byte - 0x80)];
                    }
                }
            }
            Self::Koi8R => to_koi8_r(data),
        }
    }
}

pub(super) fn http_text(text: String) -> String {
    // Values are still UTF-8 here. Leave ordinary text borrowed from the
    // caller's allocation and avoid a code-page round trip on HTML output.
    fn substitute(c: char) -> Option<char> {
        let n = match c {
            'Ђ' => 0, 'Ѓ' => 1, '‚' => 2, 'ѓ' => 3, '„' => 4, '…' => 5, '†' => 6, '‡' => 7,
            '€' => 8, '‰' => 9, 'Љ' => 10, '‹' => 11, 'Њ' => 12, 'Ќ' => 13, 'Ћ' => 14, 'Џ' => 15,
            _ => return None,
        };
        Some(char::from(LINE_ART[n]))
    }
    if text.is_ascii() || !text.chars().any(|c| substitute(c).is_some()) {
        return text;
    }
    text.chars().map(|c| substitute(c).unwrap_or(c)).collect()
}

fn to_koi8_r(bytes: &mut [u8]) {
    // The legacy single-byte conversion substitutes line drawing characters
    // and spaces for unrepresentable punctuation, never multi-byte escapes.
    const UPPER: &[u8; 32] = b"\xe1\xe2\xf7\xe7\xe4\xe5\xf6\xfa\xe9\xea\xeb\xec\xed\xee\xef\xf0\
                               \xf2\xf3\xf4\xf5\xe6\xe8\xe3\xfe\xfb\xfd\xff\xf9\xf8\xfc\xe0\xf1";
    for b in bytes {
        *b = match *b {
            0..=127 => continue,
            0x80..=0x8f => LINE_ART[usize::from(*b - 0x80)],
            0xa8 => 0xb3,
            0xb8 => 0xa3,
            0xc0..=0xdf => UPPER[usize::from(*b - 0xc0)],
            0xe0..=0xff => UPPER[usize::from(*b - 0xe0)] - 0x20,
            _ => b' ',
        };
    }
}

fn bytes(text: &str) -> Result<Vec<u8>, Fault> {
    let text = text.split('\0').next().unwrap_or("");
    let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(text);
    if bad {
        return Err("KS stream serialization encoding".into());
    }
    Ok(bytes.into_owned())
}

fn number_text(n: f64) -> String {
    let text = native_number_text(n);
    if let Some((mantissa, exponent)) = text.split_once('e') {
        if let Ok(exponent) = exponent.parse::<i32>() {
            return format!(
                "{mantissa}e{}{abs:03}",
                if exponent < 0 { "-" } else { "+" },
                abs = exponent.unsigned_abs()
            );
        }
    }
    text
}

struct Writer {
    data: Vec<u8>,
    active: HashSet<usize>,
}
impl Writer {
    fn put(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        if self.data.len().saturating_add(bytes.len()) > MAX_BYTES {
            return Err("KS serialized stream size limit".into());
        }
        self.data.extend_from_slice(bytes);
        Ok(())
    }
    fn word(&mut self, n: u16) -> Result<(), Fault> {
        self.put(&n.to_le_bytes())
    }
    fn dword(&mut self, n: u32) -> Result<(), Fault> {
        self.put(&n.to_le_bytes())
    }
    fn string(&mut self, text: &str) -> Result<(), Fault> {
        let data = bytes(text)?;
        let count = data.len() as u16;
        self.word(count)?;
        self.put(&data[..usize::from(count)])
    }
    fn object_value(
        &mut self,
        rt: &mut Runtime<'_>,
        name: &str,
        v: &Value,
        depth: usize,
    ) -> Result<(), Fault> {
        self.word(5)?;
        self.string(name)?;
        let size_at = self.data.len();
        self.dword(0)?;
        self.body(rt, v, depth + 1)?;
        let size = (self.data.len() - size_at - 4) as u32;
        self.data[size_at..size_at + 4].copy_from_slice(&size.to_le_bytes());
        Ok(())
    }
    fn value(&mut self, rt: &mut Runtime<'_>, v: &Value, depth: usize) -> Result<(), Fault> {
        rt.tick()?;
        match v {
            Value::Null => self.word(0),
            Value::Number(Number::Integer(n)) => {
                self.word(3)?;
                self.dword(*n as u32)
            }
            Value::Bool(n) => {
                self.word(4)?;
                self.dword(u32::from(*n))
            }
            Value::Number(Number::Real(n)) => {
                self.word(9)?;
                self.string(&number_text(*n))
            }
            Value::String(_) => self.object_value(rt, "String", v, depth),
            Value::Array(_) => self.object_value(rt, "Array", v, depth),
            Value::Object(owner) => {
                let name = if class::name(v).is_some() {
                    "Class".to_owned()
                } else {
                    let constructor = owner.borrow().get("\0constructor").cloned();
                    match constructor {
                        Some(Value::Function(f)) => f
                            .name
                            .clone()
                            .or_else(|| f.properties.borrow().get("\0name").map(Value::text))
                            .unwrap_or_default(),
                        _ => "Object".into(),
                    }
                };
                self.object_value(rt, &name, v, depth)
            }
            Value::Function(_) => self.object_value(rt, "Function", v, depth),
            Value::Date(_) => self.object_value(rt, "Date", v, depth),
            _ => Err("KS serialized value class is not implemented".into()),
        }
    }
    fn body(&mut self, rt: &mut Runtime<'_>, v: &Value, depth: usize) -> Result<(), Fault> {
        if depth > MAX_DEPTH {
            return Err("KS serialization nesting limit".into());
        }
        match v {
            Value::String(text) => self.string(&text.borrow()),
            Value::Function(function) => {
                shared_graph::refresh(&function.properties)?;
                let prototype = function.properties.borrow().get("prototype").cloned();
                match prototype {
                    Some(v @ Value::Object(_)) => self.body(rt, &v, depth),
                    _ => self.word(u16::MAX),
                }
            }
            Value::Date(date) => {
                let p = date.borrow().parts();
                let year = (p[0] as u16).to_be_bytes();
                self.put(&[
                    year[0],
                    year[1],
                    (p[1] + 1) as u8,
                    p[2] as u8,
                    p[3] as u8,
                    p[4] as u8,
                    p[5] as u8,
                    (p[6] / 10) as u8,
                ])?;
                self.word(u16::MAX)
            }
            Value::Array(owner) | Value::Object(owner) => {
                let id = Rc::as_ptr(owner) as usize;
                if !self.active.insert(id) {
                    return Err("Cyclic KS stream serialization".into());
                }
                shared_graph::refresh(owner)?;
                let fields = owner.borrow().clone();
                let result = (|| {
                    if matches!(v, Value::Array(_)) {
                        let count = fields
                            .get("length")
                            .map(Value::number)
                            .transpose()?
                            .unwrap_or(0.0) as usize;
                        if count > MAX_ITEMS {
                            return Err("KS serialization item limit".into());
                        }
                        self.dword(count as u32)?;
                        for i in 0..count {
                            self.value(
                                rt,
                                fields.get(&i.to_string()).unwrap_or(&Value::Null),
                                depth,
                            )?;
                        }
                    } else {
                        // Native orders property names by their CP1251 bytes,
                        // which differs from Unicode order (for example ё/А).
                        let mut keys: Vec<_> = fields
                            .keys()
                            .filter(|key| !key.starts_with('\0'))
                            .map(|key| bytes(key).map(|encoded| (encoded, key)))
                            .collect::<Result<_, _>>()?;
                        keys.sort_by(|a, b| a.0.cmp(&b.0));
                        for (_, key) in keys {
                            self.value(rt, &fields[key], depth)?;
                            self.string(key)?;
                        }
                        self.word(u16::MAX)?;
                    }
                    Ok(())
                })();
                self.active.remove(&id);
                result
            }
            _ => Err("KS serialized object class is not implemented".into()),
        }
    }
}

pub(super) fn write(
    rt: &mut Runtime<'_>,
    values: &[Value],
    encoding: TextEncoding,
) -> Result<Vec<u8>, Fault> {
    let mut out = Writer {
        data: Vec::new(),
        active: HashSet::new(),
    };
    for value in values {
        if matches!(
            value,
            Value::Array(_) | Value::Object(_) | Value::Date(_) | Value::Function(_)
        ) {
            out.body(rt, value, 0)?;
        } else {
            let text = match value {
                Value::Number(Number::Real(n)) => number_text(*n),
                _ => value.text(),
            };
            let mut part = bytes(&text)?;
            encoding.apply(&mut part);
            out.put(&part)?;
        }
    }
    Ok(out.data)
}

pub(super) fn is_target(values: &[Value]) -> bool {
    matches!(
        values.first(),
        Some(
            Value::String(_)
                | Value::Array(_)
                | Value::Object(_)
                | Value::Date(_)
                | Value::Function(_)
        )
    )
}

enum Origin {
    File(Arc<file_access::WriteFile>, u64),
    Stream(Rc<InputStream>, usize),
}
impl Origin {
    fn set_position(&self, at: usize) -> Result<(), Fault> {
        use std::io::{Seek, SeekFrom};
        match self {
            Self::File(source, start) => {
                let _log = source.lock_log()?;
                source
                    .file
                    .borrow_mut()
                    .as_mut()
                    .ok_or("file closed")?
                    .seek(SeekFrom::Start(start + at as u64))
                    .map_err(|e| e.to_string())?;
            }
            Self::Stream(source, start) => {
                let mut s = source.borrow_mut();
                if s.closed {
                    return Err("stream closed".into());
                }
                s.position = (start + at).min(s.data.len());
                s.copied_write_end = None;
            }
        }
        Ok(())
    }
    fn position(&self) -> Result<usize, Fault> {
        use std::io::Seek;
        let at = match self {
            Self::File(source, start) => {
                let _log = source.lock_log()?;
                source
                    .file
                    .borrow_mut()
                    .as_mut()
                    .ok_or("file closed")?
                    .stream_position()
                    .map_err(|e| e.to_string())?
                    .checked_sub(*start)
            }
            Self::Stream(source, start) => {
                let s = source.borrow();
                if s.closed {
                    return Err("stream closed".into());
                }
                s.position.checked_sub(*start).map(|n| n as u64)
            }
        };
        at.and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| Fault::api(604, "Constructor moved before the serialized input"))
    }
}

pub(super) struct Reader<'a> {
    data: &'a [u8],
    pub at: usize,
    eof_code: u32,
    origin: Option<Origin>,
}
impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            eof_code: 650,
            origin: None,
        }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Fault> {
        let start = self.at;
        self.at = start.saturating_add(n).min(self.data.len());
        if self.at - start != n {
            return Err(Fault::api(
                self.eof_code,
                "Unexpected end of serialized stream",
            ));
        }
        Ok(&self.data[start..self.at])
    }
    fn word(&mut self) -> Result<u16, Fault> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn dword(&mut self) -> Result<u32, Fault> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<String, Fault> {
        let n = usize::from(self.word()?);
        let bytes = self.take(n)?;
        Ok(crate::db::decode(
            bytes.split(|b| *b == 0).next().unwrap_or_default(),
        ))
    }
    fn value(&mut self, rt: &mut Runtime<'_>, tag: u16, depth: usize) -> Result<Value, Fault> {
        rt.tick()?;
        if depth > MAX_DEPTH {
            return Err("KS deserialization nesting limit".into());
        }
        match tag {
            0 => Ok(Value::Null),
            3 => Ok(Value::integer(self.dword()? as i32 as i64)),
            4 => Ok(Value::Bool(self.dword()? != 0)),
            9 => {
                let text = self.string()?;
                let n = match text.as_str() {
                    "1.#INF" => f64::INFINITY,
                    "-1.#INF" => f64::NEG_INFINITY,
                    "1.#IND" | "-1.#IND" | "1.#QNAN" | "-1.#QNAN" => f64::NAN,
                    _ => text
                        .parse()
                        .map_err(|_| Fault::api(652, "Invalid serialized number"))?,
                };
                Ok(Value::real(n))
            }
            5 => {
                let name = self.string()?;
                let count = self.dword()? as usize;
                let data = self.take(count)?;
                // The body has already been buffered when native invokes a
                // constructor. Publish that outer position, without holding
                // a stream/file lock while arbitrary KS code runs.
                if let Some(origin) = &self.origin {
                    origin.set_position(self.at)?;
                }
                let mut input = Reader::new(data);
                // The envelope body is an independent bounded memory stream.
                // Native reports its EOF as 604, versus 650 in the outer stream.
                input.eof_code = 604;
                let result = (|| match name.as_str() {
                    "String" => Ok(Value::String(input.string()?.into())),
                    "Array" => {
                        let v = Value::Array(Rc::new(RefCell::new(HashMap::from([(
                            "length".into(),
                            Value::integer(0),
                        )]))));
                        input.load(rt, &v, depth + 1)?;
                        Ok(v)
                    }
                    "Date" => {
                        let value = Value::Date(input.date()?.handle());
                        input.host_fields(rt, &value, depth + 1)?;
                        Ok(value)
                    }
                    _ => {
                        // Resolve user classes in the active KS environment,
                        // including local declarations and loaded libraries.
                        // Like native, invoke the constructor without arguments
                        // before loading fields through the ordinary setters.
                        // No script code is taken from the serialized payload.
                        let constructor = if name.is_empty() {
                            None
                        } else {
                            rt.get_binding(&name)?
                        };
                        if let Some(Value::Function(function)) = constructor {
                            let value = rt.construct_user(function, &[])?;
                            input.load(rt, &value, depth + 1)?;
                            Ok(value)
                        } else {
                            // Native does not reconstruct plain Object. An
                            // absent/anonymous class can crash native; safely
                            // skip its length-delimited body here instead.
                            Ok(Value::Null)
                        }
                    }
                })();
                if let Some(origin) = &self.origin {
                    self.at = origin.position()?;
                    if self.at > self.data.len() {
                        return Err(Fault::api(
                            604,
                            "Constructor moved outside the serialized input",
                        ));
                    }
                }
                result
            }
            _ => Ok(Value::Null),
        }
    }
    fn date(&mut self) -> Result<super::super::date::Date, Fault> {
        let p = self.take(8)?;
        let date = super::super::date::Date::from_stored_parts([
            u16::from_be_bytes([p[0], p[1]]) as i64,
            i64::from(p[2]) - 1,
            i64::from(p[3]),
            i64::from(p[4]),
            i64::from(p[5]),
            i64::from(p[6]),
            i64::from(p[7]) * 10,
        ])
        .map_err(|_| Fault::api(786, "Invalid serialized date"))?;
        Ok(date)
    }
    pub fn load(
        &mut self,
        rt: &mut Runtime<'_>,
        target: &Value,
        depth: usize,
    ) -> Result<(), Fault> {
        match target {
            Value::String(text) => {
                // A failed read leaves the same string empty. Publish one
                // final value so other executors cannot observe a temporary
                // clear during a successful read.
                match self.string() {
                    Ok(mut value) => {
                        if let Some(end) = value.find('\0') {
                            value.truncate(end);
                        }
                        text.replace(value);
                        Ok(())
                    }
                    Err(error) => {
                        text.replace(String::new());
                        Err(error)
                    }
                }
            }
            Value::Date(d) => {
                // Native publishes the calendar before reading the property
                // list, even when that list later ends with an EOF error.
                *d.borrow_mut() = self.date()?;
                self.host_fields(rt, target, depth)
            }
            Value::Function(_) | Value::Object(_) => self.host_fields(rt, target, depth),
            Value::Array(owner) => {
                let change = shared_graph::Mutation::begin(Some(owner), None)?;
                let result = self.fields(rt, target, owner, depth);
                // Native leaves successfully loaded fields (and reserved array
                // slots) visible when subsequent data is truncated.
                change.finish(Ok(()))?;
                result
            }
            _ => Err("KS stream target is not implemented".into()),
        }
    }
    fn host_fields(
        &mut self,
        rt: &mut Runtime<'_>,
        target: &Value,
        depth: usize,
    ) -> Result<(), Fault> {
        for _ in 0..MAX_ITEMS {
            let tag = self.word()?;
            if tag == u16::MAX {
                return Ok(());
            }
            let value = self.value(rt, tag, depth)?;
            let key = self.string()?;
            if !matches!(value, Value::Null) && !key.starts_with('\0') {
                let owner = if let Value::Object(object) = target {
                    Self::property_owner(object, &key)?
                        .map(Value::Object)
                        .unwrap_or_else(|| target.clone())
                } else {
                    target.clone()
                };
                rt.assign_member(owner, key, value)?;
            }
        }
        Err("KS deserialization item limit".into())
    }
    // Native deserialization updates an existing property in the instance's
    // prototype chain. A new property is added to the target itself.
    fn property_owner(object: &Object, key: &str) -> Result<Option<Object>, Fault> {
        let mut current = Some(object.clone());
        let mut seen = HashSet::new();
        while let Some(owner) = current {
            if seen.len() >= MAX_DEPTH || !seen.insert(Rc::as_ptr(&owner) as usize) {
                return Err("prototype chain cycle/depth limit".into());
            }
            shared_graph::refresh(&owner)?;
            let fields = owner.borrow();
            if fields.contains_key(key) {
                return Ok(Some(owner.clone()));
            }
            current = match fields.get("\0prototype") {
                Some(Value::Object(parent)) => Some(parent.clone()),
                _ => None,
            };
        }
        Ok(None)
    }
    fn fields(
        &mut self,
        rt: &mut Runtime<'_>,
        target: &Value,
        owner: &Object,
        depth: usize,
    ) -> Result<(), Fault> {
        if matches!(target, Value::Array(_)) {
            let count = self.dword()? as usize;
            let old = owner
                .borrow()
                .get("length")
                .map(Value::number)
                .transpose()?
                .unwrap_or(0.0) as usize;
            let size = count
                .checked_add(old)
                .filter(|n| *n <= MAX_ITEMS)
                .ok_or_else(|| Fault::api(652, "Serialized array allocation limit"))?;
            rt.numeric_arrays.invalidate(owner);
            let mut replacement = HashMap::new();
            replacement
                .try_reserve(size.saturating_add(1))
                .map_err(|_| Fault::api(652, "Array allocation"))?;
            for (key, value) in owner.borrow().iter() {
                let key = array_index(key, old)
                    .map(|i| (i + count).to_string())
                    .unwrap_or_else(|| key.clone());
                replacement.insert(key, value.clone());
            }
            for i in 0..count {
                replacement.insert(i.to_string(), Value::Null);
            }
            replacement.insert("length".into(), Value::integer(size as i64));
            *owner.borrow_mut() = replacement;
            for i in 0..count {
                let tag = self.word()?;
                let value = self.value(rt, tag, depth)?;
                owner.borrow_mut().insert(i.to_string(), value);
            }
        } else {
            for _ in 0..MAX_ITEMS {
                let tag = self.word()?;
                if tag == u16::MAX {
                    return Ok(());
                }
                let value = self.value(rt, tag, depth)?;
                let key = self.string()?;
                if !matches!(value, Value::Null) && !key.starts_with('\0') {
                    object_slots::insert(&mut owner.borrow_mut(), key, value);
                }
            }
            return Err("KS deserialization item limit".into());
        }
        Ok(())
    }
}

impl Runtime<'_> {
    pub(super) fn read_serialized_file(
        &mut self,
        source: &Arc<file_access::WriteFile>,
        target: &Value,
    ) -> Result<Value, Fault> {
        use std::io::{Read, Seek, SeekFrom};
        let (start, data) = {
            let _log = source.lock_log()?;
            let mut handle = source.file.borrow_mut();
            let file = handle.as_mut().ok_or("file closed")?;
            let start = file.stream_position().map_err(|e| e.to_string())?;
            if file
                .metadata()
                .map_err(|e| e.to_string())?
                .len()
                .saturating_sub(start)
                > MAX_BYTES as u64
            {
                return Err("KS serialized file size limit".into());
            }
            let mut data = Vec::new();
            file.read_to_end(&mut data).map_err(|e| e.to_string())?;
            file.seek(SeekFrom::Start(start))
                .map_err(|e| e.to_string())?;
            (start, data)
        };
        let mut input = Reader::new(&data);
        input.origin = Some(Origin::File(source.clone(), start));
        // Constructors may themselves use File or write to the log. Never
        // keep a file borrow or the shared log mutex across KS execution.
        let result = input.load(self, target, 0);
        let _log = source.lock_log()?;
        let mut handle = source.file.borrow_mut();
        let file = handle.as_mut().ok_or("file closed")?;
        file.seek(SeekFrom::Start(start + input.at as u64))
            .map_err(|e| e.to_string())?;
        result.map(|_| Value::Null)
    }
    pub(super) fn read_serialized_stream(
        &mut self,
        stream: &Rc<InputStream>,
        target: &Value,
    ) -> Result<Value, Fault> {
        let (start, bytes) = {
            let s = stream.borrow();
            if s.closed {
                return Err("stream closed".into());
            }
            (s.position, s.data[s.position..].to_vec())
        };
        let mut input = Reader::new(&bytes);
        input.origin = Some(Origin::Stream(stream.clone(), start));
        let result = input.load(self, target, 0);
        let mut s = stream.borrow_mut();
        s.position = (start + input.at).min(s.data.len());
        s.copied_write_end = None;
        result.map(|_| Value::Null)
    }
}
