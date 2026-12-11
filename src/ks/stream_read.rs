use super::*;

// KS stream arguments use a signed 32-bit integer, not string/boolean/real
// coercion. Extra evaluated arguments are ignored by the native methods.
pub(super) fn integer(values: &[Value]) -> Result<i32, Fault> {
    match values.first() {
        Some(Value::Number(Number::Integer(n))) => Ok(*n as i32),
        _ => Err(Fault::api(7002, "")),
    }
}

pub(super) fn byte_count(values: &[Value]) -> Result<usize, Fault> {
    if matches!(values.first(), Some(Value::String(_) | Value::Object(_) | Value::Array(_))) {
        return Err("stream.read object deserialization is not implemented".into());
    }
    let count = integer(values)?;
    if count < 0 { return Err(Fault::api(7002, "")); }
    Ok(count as usize)
}

pub(super) fn line_limit(values: &[Value]) -> Result<u32, Fault> {
    if values.is_empty() { Ok(0) } else { Ok(integer(values)? as u32) }
}

pub(super) fn text(bytes: &[u8], charset: &str) -> Result<Value, Fault> {
    // read(n) consumes n bytes, but the returned native String ends at NUL.
    // The caller has already advanced the byte cursor past the complete read.
    let bytes = bytes.split(|b| *b == 0).next().unwrap_or_default();
    let text = if charset == "utf-8" {
        std::str::from_utf8(bytes)
            .map_err(|_| Fault::from("invalid UTF-8 stream"))?
            .to_owned()
    } else {
        crate::db::decode(bytes)
    };
    Ok(Value::String(text.into()))
}

pub(super) fn line(stream: &mut StreamData, limit: u32) -> Result<Value, Fault> {
    stream.copied_write_end = None;
    let mut input = &stream.data[stream.position..];
    let bytes = line_bytes(&mut input, limit, usize::MAX)?;
    stream.position = stream.data.len() - input.len();
    match bytes {
        Some(bytes) => text(&bytes, &stream.charset),
        None => Ok(Value::Null),
    }
}

// Buffered files and in-memory streams share the same cursor rules. A file
// caller can retain its allocation limit without an extra per-byte system call.
pub(super) fn line_bytes(input: &mut impl std::io::BufRead, limit: u32, max_bytes: usize)
    -> Result<Option<Vec<u8>>, Fault>
{
    let mut bytes = Vec::new();
    let mut total = 0usize;
    loop {
        let chunk = input.fill_buf().map_err(|e| e.to_string())?;
        if chunk.is_empty() { return Ok((total != 0).then_some(bytes)); }
        let mut consumed = 0;
        let mut done = false;
        for &byte in chunk {
            consumed += 1;
            total += 1;
            if total > max_bytes {
                input.consume(consumed);
                return Err("file line size limit".into());
            }
            // Native readLine fetches the next byte before checking the limit,
            // consuming the delimiter or one look-ahead byte as well.
            if (limit != 0 && bytes.len() >= limit as usize) || byte == b'\n' {
                done = true;
                break;
            }
            if byte != b'\r' && byte != 0 { bytes.push(byte); }
        }
        input.consume(consumed);
        if done { return Ok(Some(bytes)); }
    }
}
