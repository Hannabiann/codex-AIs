//! Portable CAdESCOM.HashedData. The COM surface follows measured kodweb
//! behavior; cryptographic primitives come from RustCrypto, not from KS.
use super::*;
use streebog::digest::DynDigest;
use std::borrow::Cow;

pub(super) type Handle = Arc<super::super::shared_cell::Cell<HashedData>>;
trait SharedDigest: DynDigest + Send {
    fn clone_shared(&self) -> Box<dyn SharedDigest>;
}
impl<T: DynDigest + Clone + Send + 'static> SharedDigest for T {
    fn clone_shared(&self) -> Box<dyn SharedDigest> { Box::new(self.clone()) }
}
pub(super) struct HashedData {
    algorithm: i32,
    encoding: i32,
    pending: Option<Box<dyn SharedDigest>>,
    value: Option<String>,
}
impl std::fmt::Debug for HashedData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HashedData").field("algorithm", &self.algorithm)
            .field("encoding", &self.encoding).finish_non_exhaustive()
    }
}
impl Default for HashedData {
    fn default() -> Self {
        Self { algorithm: 100, encoding: 0, pending: None, value: None }
    }
}
fn error(message: impl Into<String>) -> Fault {
    Fault::api(7075, format!("CAdESCOM.HashedData: {}", message.into()))
}
fn engine(algorithm: i32) -> Result<Box<dyn SharedDigest>, Fault> {
    Ok(match algorithm {
        0 => Box::<sha1::Sha1>::default(),
        3 => Box::<md5::Md5>::default(),
        4 => Box::<sha2::Sha256>::default(),
        5 => Box::<sha2::Sha384>::default(),
        6 => Box::<sha2::Sha512>::default(),
        100 => Box::<gost94::Gost94CryptoPro>::default(),
        101 => Box::<streebog::Streebog256>::default(),
        102 => Box::<streebog::Streebog512>::default(),
        _ => return Err(error(format!("unsupported hash algorithm {algorithm}"))),
    })
}
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes { s.push(DIGITS[(b >> 4) as usize] as char); s.push(DIGITS[(b & 15) as usize] as char); }
    s
}
// Native KS passes real numbers to automation as an empty variant. Integer,
// String, Bool and undefined conversions are verified separately.
fn automation_text(value: &Value) -> Cow<'_, str> {
    match value {
        Value::String(s) => Cow::Borrowed(s),
        Value::Null | Value::Number(Number::Real(_)) => Cow::Borrowed(""),
        _ => Cow::Owned(value.text()),
    }
}
fn automation_i32(value: &Value) -> Result<i32, Fault> {
    match value {
        Value::Number(Number::Integer(n)) => i32::try_from(*n).map_err(|_| error("integer overflow")),
        Value::Number(Number::Real(_)) | Value::Null => Ok(0),
        Value::Bool(v) => Ok(if *v { -1 } else { 0 }),
        Value::String(s) => s.trim().parse().map_err(|_| error("integer value required")),
        _ => Err(error("integer value required")),
    }
}
impl HashedData {
    fn reset(&mut self) { self.pending = None; self.value = None; }
    fn value(&mut self) -> Result<String, Fault> {
        if let Some(hash) = self.pending.take() { self.value = Some(hex(&hash.finalize())); }
        self.value.clone().ok_or_else(|| error("hash is not initialized"))
    }
    fn begin(&mut self) -> Result<&mut dyn SharedDigest, Fault> {
        if self.pending.is_none() { self.pending = Some(engine(self.algorithm)?); self.value = None; }
        Ok(self.pending.as_deref_mut().unwrap())
    }
    fn hash(&mut self, text: &str) -> Result<(), Fault> {
        // Validate Base64 before feeding any bytes: a rejected chunk must not
        // corrupt an already accumulated hash. Decoding uses a bounded buffer.
        let mut staged = match &self.pending {
            Some(hash) => hash.clone_shared(), None => engine(self.algorithm)?,
        };
        match self.encoding {
            0 => {
                let hash = &mut staged;
                let mut buf = [0u8; 8192];
                let mut used = 0;
                for unit in text.encode_utf16() {
                    buf[used..used+2].copy_from_slice(&unit.to_le_bytes()); used += 2;
                    if used == buf.len() {
                        crate::execution::check()?; hash.update(&buf); used = 0;
                    }
                }
                hash.update(&buf[..used]);
            }
            1 => {
                let input = base64_payload(text)?;
                visit_base64(input, |_| Ok(()))?;
                let hash = &mut staged;
                visit_base64(input, |bytes| { hash.update(bytes); Ok(()) })?;
            }
            _ => return Err(error(format!("unsupported data encoding {}", self.encoding))),
        }
        crate::execution::check()?;
        self.pending = Some(staged); self.value = None;
        Ok(())
    }
    fn set_hash(&mut self, text: &str) -> Result<(), Fault> {
        if self.pending.is_some() { return Err(error("Hash is already in progress")); }
        // CAdESCOM initializes an empty context even if supplied hex is invalid.
        let size = self.begin()?.output_size();
        let mut bytes = Vec::with_capacity(size);
        let mut high = None;
        for c in text.bytes().filter(|c| !c.is_ascii_whitespace()) {
            let n = match c {
                b'0'..=b'9' => c - b'0', b'a'..=b'f' => c-b'a'+10, b'A'..=b'F' => c-b'A'+10,
                _ => return Err(error("invalid hexadecimal hash")),
            };
            if let Some(h) = high.take() { bytes.push(h * 16 + n); } else { high = Some(n); }
            if bytes.len() > size { return Err(error("invalid hash length")); }
        }
        if high.is_some() || bytes.len() != size { return Err(error("invalid hash length")); }
        self.pending = None; self.value = Some(hex(&bytes)); Ok(())
    }
}

fn base64_payload(text: &str) -> Result<&str, Fault> {
    let text = text.split('\0').next().unwrap_or("");
    if text.is_empty() { return Err(error("empty Base64 input")); }
    if let Some(start) = text.find("-----BEGIN ") {
        let text = &text[start+11..];
        let at = text.find("-----").ok_or_else(|| error("invalid Base64 header"))?;
        let label = &text[..at]; let body = &text[at+5..];
        let end = body.find(&format!("-----END {label}-----")).ok_or_else(|| error("missing Base64 footer"))?;
        Ok(&body[..end])
    } else { Ok(text) }
}
fn visit_base64(text: &str, mut output: impl FnMut(&[u8]) -> Result<(), Fault>) -> Result<(), Fault> {
    let mut group = [0u8; 4]; let mut count = 0; let mut ended = false;
    let mut buf = [0u8; 48 * 1024]; let mut used = 0;
    for (i,c) in text.bytes().enumerate() {
        if i % 65536 == 0 { crate::execution::check()?; }
        if c.is_ascii_whitespace() { continue; }
        if ended { return Err(error("data after Base64 padding")); }
        group[count] = match c {
            b'A'..=b'Z' => c-b'A', b'a'..=b'z' => c-b'a'+26, b'0'..=b'9' => c-b'0'+52,
            b'+' => 62, b'/' => 63, b'=' => 64, _ => return Err(error("invalid Base64 character")),
        };
        count += 1;
        if count != 4 { continue; }
        let [a,b,c,d] = group;
        if a == 64 || b == 64 || c == 64 && d != 64 { return Err(error("invalid Base64 padding")); }
        buf[used] = (a << 2) | (b >> 4); used += 1;
        if c < 64 { buf[used] = (b << 4) | (c >> 2); used += 1; }
        if d < 64 { buf[used] = (c << 6) | d; used += 1; }
        // CryptStringToBinary accepts unused low padding bits.
        ended = d == 64; count = 0;
        if used >= buf.len()-3 { output(&buf[..used])?; used = 0; }
    }
    if count != 0 { return Err(error("invalid Base64 length")); }
    output(&buf[..used])
}

pub(super) fn construct() -> Value { Value::HashedData(Arc::new(super::super::shared_cell::Cell::new(HashedData::default()))) }
pub(super) fn member(object: &Handle, key: &str) -> Result<Value, Fault> {
    let mut h = object.borrow_mut();
    match key.to_ascii_lowercase().as_str() {
        "algorithm" => Ok(Value::integer(h.algorithm as i64)),
        "dataencoding" => Ok(Value::integer(h.encoding as i64)),
        "value" => h.value().map(|s| Value::String(s.into())),
        "hash" | "sethashvalue" => Ok(Value::HashedDataMethod(object.clone(), key.into())),
        _ => Err(error(format!("unknown member {key}"))),
    }
}
pub(super) fn set_property(object: &Handle, key: &str, value: &Value) -> Result<(), Fault> {
    let mut h = object.borrow_mut();
    match key.to_ascii_lowercase().as_str() {
        "algorithm" => { h.algorithm = automation_i32(value)?; h.reset(); }
        "dataencoding" => { h.encoding = automation_i32(value)?; h.reset(); }
        _ => return Err(error(format!("property {key} is not writable"))),
    }
    Ok(())
}
pub(super) fn call(object: &Handle, method: &str, values: &[Value]) -> Result<Value, Fault> {
    crate::execution::check()?;
    match (method.to_ascii_lowercase().as_str(), values) {
        ("hash", [value]) => object.borrow_mut().hash(&automation_text(value))?,
        ("sethashvalue", [value]) => object.borrow_mut().set_hash(&automation_text(value))?,
        ("algorithm" | "dataencoding" | "value", []) => {},
        _ => return Err(error(format!("invalid call {method}"))),
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    include!("hashed_data_cases.rs");

    #[test]
    fn source_and_bytecode_match_kodweb_cadescom() {
        let mut failures = Vec::new();
        for &(name, source, expected) in HASHED_DATA_CASES {
            for compiled in [false, true] {
                let result = (if compiled {
                    crate::ks::compiler::compile(source).and_then(|b| crate::ks::compiled::parse(&b))
                } else { parser::parse(source).map_err(|e| e.to_string()) })
                    .and_then(|ast| Runtime::new("/test").run(&ast));
                if result.as_deref() != Ok(expected) {
                    failures.push(format!("{name} compiled={compiled}: {result:?}; expected {expected:?}"));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn binary_hash_is_streaming_and_matches_native_at_65537_bytes() {
        let bytes: Vec<u8> = (0..65537).map(|i| (i * 37 + 19) as u8).collect();
        let mut h = HashedData { algorithm: 101, encoding: 1, ..Default::default() };
        for chunk in bytes.chunks(1023) {
            h.hash(&base64::encode_bytes(chunk).unwrap()).unwrap();
        }
        let expected = "382E7F3EBB37D12DB5F64BA0F48F5B12E2592179EFCEB04C32BD2F86B1E1F268";
        assert_eq!(h.value().unwrap(), expected);
        assert_eq!(h.value().unwrap(), expected);
    }
}
