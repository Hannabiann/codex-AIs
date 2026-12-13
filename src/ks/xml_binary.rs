//! Binary MSXML datatypes, including the observed MSXML3 lexical profile.
use super::*;

fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}
pub(super) fn decode(kind: &str, text: &str, legacy: bool) -> Result<Vec<u8>, Fault> {
    let bytes = if kind == "bin.hex" {
        // MSXML3 computes allocation and odd-digit alignment before removing
        // internal whitespace. Its uninitialized tail is nondeterministic;
        // retain the alignment but always zero-fill that tail here.
        let count = if legacy {
            text.len()
        } else {
            text.bytes().filter(|b| !space(*b)).count()
        };
        let mut output = Vec::with_capacity(count.div_ceil(2));
        let mut high = (count % 2 != 0).then_some(0u8);
        for b in text.bytes().filter(|b| !space(*b)) {
            let digit = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => return Err(error("Invalid XML hex digit")),
            };
            if let Some(h) = high.take() {
                output.push(h * 16 + digit);
            } else {
                high = Some(digit);
            }
        }
        output.resize(count.div_ceil(2), 0);
        output
    } else if legacy {
        // MSXML3 accepts incomplete padding and nonzero unused bits, but
        // rejects characters (including whitespace) inside the padding tail.
        let (data, padding) = text.split_once('=').unwrap_or((text, ""));
        if !padding.bytes().all(|b| b == b'=') {
            return Err(error("Invalid XML base64 padding"));
        }
        let mut accumulator = 0u32;
        let mut bits = 0;
        let mut output = Vec::new();
        for b in data.bytes() {
            if space(b) {
                continue;
            }
            let digit = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return Err(error("Invalid XML base64 digit")),
            };
            accumulator = (accumulator << 6) | digit as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                output.push((accumulator >> bits) as u8);
            }
        }
        output
    } else {
        if text.bytes().any(|b| b.is_ascii_whitespace() && !space(b)) {
            return Err(error("Invalid XML base64 whitespace"));
        }
        base64::decode_bytes(text).map_err(error)?
    };
    Ok(bytes)
}
pub(super) fn encode(kind: &str, bytes: &[u8]) -> Result<String, Fault> {
    Ok(if kind == "bin.hex" {
        const HEX: &[u8] = b"0123456789abcdef";
        bytes
            .iter()
            .flat_map(|b| {
                [
                    HEX[(b >> 4) as usize] as char,
                    HEX[(b & 15) as usize] as char,
                ]
            })
            .collect()
    } else {
        let encoded = base64::encode_bytes(bytes)?;
        encoded
            .as_bytes()
            .chunks(72)
            .map(|s| std::str::from_utf8(s).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    })
}
