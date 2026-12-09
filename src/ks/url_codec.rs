//! KS byte-string URL helpers. HTTP request validation remains in server.rs.
use super::*;

fn bytes(text: &str) -> Result<Vec<u8>, Fault> {
    let (bytes, _, bad) = encoding_rs::WINDOWS_1251.encode(text);
    if bad { return Err(Fault::api(7002, "String cannot be encoded as CP1251")); }
    Ok(bytes.into_owned())
}
pub(super) fn escape(text: &str) -> Result<String, Fault> {
    let mut out = String::new();
    for b in bytes(text)?.into_iter().take_while(|&b| b != 0) {
        if b == b' ' { out.push('+'); }
        else if b < 32 || b >= 128 || b"\"#%&'+/<=>\\".contains(&b) {
            use std::fmt::Write;
            write!(out, "%{b:02X}").unwrap();
        } else { out.push(b as char); }
    }
    Ok(out)
}
pub(super) fn unescape(text: &str) -> Result<String, Fault> {
    let input = bytes(text)?;
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let b = match input[i] {
            b'+' => b' ',
            b'%' => {
                if i + 2 >= input.len() { break; }
                // Native maps each invalid hex nibble to zero independently.
                let hex = |b: u8| (b as char).to_digit(16).unwrap_or(0) as u8;
                i += 2;
                hex(input[i - 1]) * 16 + hex(input[i])
            }
            b => b,
        };
        if b == 0 { break; }
        out.push(b);
        i += 1;
    }
    Ok(crate::db::decode(&out))
}
