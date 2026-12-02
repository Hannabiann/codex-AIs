// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (c) 2026 oxml. All rights reserved.

//! Turning bytes into the `&str` the parser wants.
//!
//! [`crate::parse`] takes `&str` and copies normalized text into its
//! owned document. This module adds a byte-oriented
//! entry point for the cases `&str` cannot express: a document in
//! UTF-16, a document in Latin-1, or a document claiming to be UTF-8
//! that is not.
//!
//! # Why this is not `encoding_rs`
//!
//! The supported encodings are UTF-8, UTF-16 in either byte order,
//! and Latin-1. The decoder uses no external dependencies. A caller needing
//! Shift-JIS can decode themselves and call [`crate::parse`].
//!
//! # Interaction with borrowing
//!
//! Decoding UTF-16 necessarily allocates: the output is a different
//! byte sequence from the input, so nothing can borrow from it. UTF-8
//! input is borrowed by [`decode`]; constructing a [`crate::Document`]
//! still copies it into the document's owned storage.

use alloc::borrow::Cow;
use alloc::string::String;

use crate::error::{Error, ErrorKind, Result};

/// A character encoding this crate can decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// UTF-8, the fast path — no transcoding.
    Utf8,
    /// UTF-16, big-endian.
    Utf16Be,
    /// UTF-16, little-endian.
    Utf16Le,
    /// ISO-8859-1, also called Latin-1.
    Latin1,
}

impl Encoding {
    /// Resolve a declared encoding name, case-insensitively.
    ///
    /// Returns `None` for a name that is well-formed but names an
    /// encoding this crate cannot decode — a different condition from a
    /// name that is not a legal `EncName` at all, which is a
    /// well-formedness error and is rejected before this is reached.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        // `eq_ignore_ascii_case` rather than allocating a lowercase
        // copy: encoding names are ASCII by definition of `EncName`.
        for (label, enc) in [
            ("utf-8", Self::Utf8),
            ("utf8", Self::Utf8),
            ("us-ascii", Self::Utf8),
            ("ascii", Self::Utf8),
            ("utf-16", Self::Utf16Le),
            ("utf-16le", Self::Utf16Le),
            ("utf-16be", Self::Utf16Be),
            ("iso-8859-1", Self::Latin1),
            ("latin1", Self::Latin1),
        ] {
            if name.eq_ignore_ascii_case(label) {
                return Some(enc);
            }
        }
        None
    }
}

/// Whether `name` is a legal `EncName` per XML 1.0 production 81.
///
/// `EncName ::= [A-Za-z] ([A-Za-z0-9._] | '-')*`
///
/// This is a well-formedness constraint, so a document declaring
/// `encoding="UTF~8"` is not merely using an encoding we lack — it is
/// malformed, and must be rejected by every parser.
#[must_use]
pub fn is_legal_encoding_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Decode `bytes` into text the parser can read.
///
/// The encoding is determined in the order the specification requires:
/// a byte-order mark wins, then the `encoding` pseudo-attribute of the
/// XML declaration, then UTF-8 by default.
///
/// # Errors
///
/// Returns [`Error`] if the declared encoding name is not a legal
/// `EncName`, if it names an encoding this crate cannot decode, or if
/// the bytes are not valid in the encoding they claim.
pub fn decode(bytes: &[u8]) -> Result<Cow<'_, str>> {
    decode_bounded(bytes, None)
}

pub(crate) fn decode_bounded(
    bytes: &[u8],
    max: Option<usize>,
) -> Result<Cow<'_, str>> {
    if let Some(text) = decode_utf16_marked(bytes, max)? {
        return Ok(Cow::Owned(text));
    }
    // A UTF-8 BOM is permitted and is not part of the document.
    let bytes = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(rest) => {
            check_bom_agrees(rest, Encoding::Utf8)?;
            rest
        }
        None => bytes,
    };
    if let Some(big_endian) = utf16_shape(bytes) {
        return Ok(Cow::Owned(utf16(bytes, big_endian, max)?));
    }
    decode_declared(bytes, max)
}

/// A document behind a UTF-16 byte-order mark, decoded and held to its
/// declaration; `None` when there is no such mark.
///
/// A BOM and a declaration that disagree make the document
/// malformed. Letting the BOM win silently produced a tree from a
/// document no conforming parser accepts -- and the disagreement is
/// usually a sign that something upstream re-encoded the bytes
/// without rewriting the declaration, which is worth surfacing.
fn decode_utf16_marked(
    bytes: &[u8],
    max: Option<usize>,
) -> Result<Option<String>> {
    let (rest, encoding) = match bytes {
        [0xFE, 0xFF, rest @ ..] => (rest, Encoding::Utf16Be),
        [0xFF, 0xFE, rest @ ..] => (rest, Encoding::Utf16Le),
        _ => return Ok(None),
    };
    let text = utf16(rest, encoding == Encoding::Utf16Be, max)?;
    check_bom_agrees(text.as_bytes(), encoding)?;
    Ok(Some(text))
}

/// UTF-16 without a BOM is still detectable: an XML document must
/// begin with `<`, which in UTF-16 is a NUL-adjacent pair. `Some(true)`
/// for big-endian.
fn utf16_shape(bytes: &[u8]) -> Option<bool> {
    match bytes {
        [0x00, 0x3C, ..] => Some(true),
        [0x3C, 0x00, ..] => Some(false),
        _ => None,
    }
}

/// Bytes with no mark and no UTF-16 shape, decoded as their
/// declaration says, or as UTF-8 when it says nothing.
fn decode_declared(bytes: &[u8], max: Option<usize>) -> Result<Cow<'_, str>> {
    match declared_encoding(bytes)? {
        Some(Encoding::Latin1) => Ok(Cow::Owned(latin1(bytes, max)?)),
        Some(Encoding::Utf16Be) => Ok(Cow::Owned(utf16(bytes, true, max)?)),
        Some(Encoding::Utf16Le) => Ok(Cow::Owned(utf16(bytes, false, max)?)),
        // UTF-8, declared or defaulted: no transcoding, so the parser
        // can still borrow from the caller's buffer.
        Some(Encoding::Utf8) | None => utf8_bounded(bytes, max),
    }
}

fn utf8_bounded(bytes: &[u8], max: Option<usize>) -> Result<Cow<'_, str>> {
    check_decoded_size(bytes.len(), max)?;
    core::str::from_utf8(bytes)
        .map(Cow::Borrowed)
        .map_err(|e| Error::new(ErrorKind::MalformedEncoding, e.valid_up_to()))
}

/// Reject a declaration that contradicts the byte-order mark.
///
/// A UTF-16 BOM with `encoding="utf-8"`, or a UTF-8 BOM with
/// `encoding="iso-8859-1"`, cannot both be true. The family has to
/// match: `UTF-16` and `UTF-16LE` agree with a little-endian mark,
/// because the mark settles a byte order the name leaves open. A name
/// this crate does not know is not a contradiction it can prove.
///
/// `head` is the document after the mark, decoded for UTF-16. Only
/// the declaration is read, so the streaming reader makes the same
/// check before the rest has arrived. Whether bytes after it are
/// UTF-8 used to decide whether a UTF-8 mark was checked at all.
pub(crate) fn check_bom_agrees(head: &[u8], from_bom: Encoding) -> Result<()> {
    let Ok(Some(declared)) = declared_encoding(head) else {
        return Ok(());
    };
    let compatible = match (from_bom, declared) {
        (Encoding::Utf8, Encoding::Utf8) => true,
        (Encoding::Utf16Be | Encoding::Utf16Le, d) => {
            matches!(d, Encoding::Utf16Be | Encoding::Utf16Le)
        }
        _ => false,
    };
    if compatible {
        Ok(())
    } else {
        Err(Error::new(ErrorKind::MalformedEncoding, 0))
    }
}

/// The `encoding` pseudo-attribute of the XML declaration, if any,
/// read from bytes and reported at a byte offset.
pub(crate) fn declared_encoding(bytes: &[u8]) -> Result<Option<Encoding>> {
    // `<?xml` followed by whitespace, as `parser::xml_declaration`
    // requires: a processing instruction whose target starts with
    // `xml` (`<?xml-stylesheet ...?>` at offset 0 is legal and common)
    // is not a declaration, and `encoding='iso-8859-1'` inside its
    // attributes silently transcoded the whole document.
    if !bytes.starts_with(b"<?xml")
        || !matches!(bytes.get(5), Some(b' ' | b'\t' | b'\r' | b'\n'))
    {
        return Ok(None);
    }
    let Some(end) = find(bytes, b"?>") else {
        return Ok(None);
    };
    let decl = &bytes[..end];
    let Some(at) = find(decl, b"encoding") else {
        return Ok(None);
    };
    let rest = &decl[at + b"encoding".len()..];
    let rest = trim_start(rest);
    let Some(rest) = rest.strip_prefix(b"=") else {
        return Ok(None);
    };
    let rest = trim_start(rest);
    let (Some(quote), Some(body)) = (rest.first().copied(), rest.get(1..))
    else {
        return Ok(None);
    };
    if quote != b'"' && quote != b'\'' {
        return Ok(None);
    }
    let Some(close) = body.iter().position(|&b| b == quote) else {
        return Ok(None);
    };
    let name = core::str::from_utf8(&body[..close])
        .map_err(|_| Error::new(ErrorKind::MalformedEncoding, at))?;

    if !is_legal_encoding_name(name) {
        return Err(Error::new(ErrorKind::MalformedEncoding, at));
    }
    Encoding::from_name(name)
        .map(Some)
        .ok_or_else(|| Error::new(ErrorKind::UnsupportedEncoding, at))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn trim_start(mut b: &[u8]) -> &[u8] {
    while matches!(b.first(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        b = &b[1..];
    }
    b
}

/// Decode UTF-16, handling surrogate pairs.
///
/// The surrogate arithmetic is delegated to `core`, so the only failure
/// this function decides for itself is a byte count that cannot be a
/// whole number of code units. Offsets point at the first byte of the
/// offending unit.
fn utf16(bytes: &[u8], big_endian: bool, max: Option<usize>) -> Result<String> {
    if !bytes.len().is_multiple_of(2) {
        return Err(Error::new(ErrorKind::MalformedEncoding, bytes.len() - 1));
    }
    let units = bytes.as_chunks::<2>().0.iter().map(|&pair| {
        if big_endian {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        }
    });

    let mut out =
        String::with_capacity((bytes.len() / 2).min(max.unwrap_or(usize::MAX)));
    let mut offset = 0;
    for unit in char::decode_utf16(units) {
        // An unpaired surrogate is not a character in any encoding, and
        // silently substituting U+FFFD would hide a corrupt document.
        let c =
            unit.map_err(|_| Error::new(ErrorKind::MalformedEncoding, offset))?;
        offset += c.len_utf16() * 2;
        check_decoded_size(out.len().saturating_add(c.len_utf8()), max)?;
        out.push(c);
    }
    Ok(out)
}

/// Decode ISO-8859-1, where every byte is the code point of the same
/// value. Check its UTF-8 size before allocating.
fn latin1(bytes: &[u8], max: Option<usize>) -> Result<String> {
    let len = bytes
        .len()
        .saturating_add(bytes.iter().filter(|b| **b >= 128).count());
    check_decoded_size(len, max)?;
    Ok(bytes.iter().map(|&b| char::from(b)).collect())
}

fn check_decoded_size(len: usize, max: Option<usize>) -> Result<()> {
    crate::limits::check_bytes(len, max, ErrorKind::DocumentTooLarge, 0)
}
