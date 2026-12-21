//! Native DocTextField objects.
//! Offsets are lengths in the original CP1251 text, not UTF-8 offsets.
use crate::{db::fields::Field, document};
#[path = "rich_text_rtf.rs"]
mod rtf_writer;
pub use rtf_writer::rtf;

#[derive(Clone, Debug)]
pub enum Item {
    ObjectList {
        area: u16,
        ids: Vec<u32>,
    },
    Inline {
        text: Box<Item>,
        pictures: Vec<(usize, std::sync::Arc<Item>)>,
    },
    Table {
        format: i32,
        rows: Vec<Row>,
        children: Vec<Item>,
    },
    Text {
        format: u16,
        start: usize,
        length: usize,
        styles: Vec<u32>,
        font_attributes: Vec<usize>,
    },
    Picture {
        width: u16,
        height: u16,
        flags: u16,
        kind: u16,
        data: Vec<u8>,
    },
}
#[derive(Clone, Debug)]
pub struct Cell {
    pub width: u16,
    pub count: usize,
    pub borders: u8,
}
#[derive(Clone, Debug)]
pub struct Row {
    pub cells: Vec<Cell>,
    pub padding: u16,
    pub margin: i16,
}
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).ok_or("rich text size overflow")?;
        let b = self
            .bytes
            .get(self.at..end)
            .ok_or("truncated rich text metadata")?;
        self.at = end;
        Ok(b)
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}
pub fn unpack(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut c = Cursor { bytes, at: 0 };
    let mut result = Vec::new();
    while c.at < bytes.len() {
        let size = c.u16()? as usize;
        let packed = c.u16()? as usize;
        c.u16()?;
        if size == 0 || size > 65000 || packed == 0 || packed > size {
            return Err("invalid metadata block".into());
        }
        let data = c.take(packed)?;
        if result.len() + size > crate::db::fields::MAX_FIELD {
            return Err("rich text metadata limit".into());
        }
        if size == packed {
            result.extend_from_slice(data)
        } else {
            result
                .extend(crate::db::fields::decompress_mode4(data, size).map_err(|e| e.to_string())?)
        }
    }
    Ok(result)
}
pub fn items(field: &Field) -> Result<Vec<Item>, String> {
    parsed_items(field, false)
}
/// Native STextField views do not render the objects. Links and auxiliary
/// style data must not prevent enumerating their text streams and lists.
pub(crate) fn field_items(field: &Field) -> Result<Vec<Item>, String> {
    parsed_items(field, true)
}
fn parsed_items(field: &Field, views: bool) -> Result<Vec<Item>, String> {
    let text = document::bytes(field)?;
    let metadata = document::metadata(field);
    if metadata.is_empty() {
        return Ok(if text.is_empty() {
            vec![]
        } else {
            vec![Item::Text {
                format: 0,
                start: 0,
                length: text.len(),
                styles: vec![],
                font_attributes: vec![],
            }]
        });
    }
    let data = unpack(metadata)?;
    let mut c = Cursor {
        bytes: &data,
        at: 0,
    };
    let mut start = 0usize;
    let out = read_items(&mut c, text.len(), &mut start, 0, &mut 10000, views)?;
    // DocTextField::Load reads the declared objects,
    // then releases the metadata stream; trailing style data is not an object.
    if (!views && c.at != data.len()) || start != text.len() {
        return Err(format!(
            "rich text metadata/text length mismatch: {} of {}, {start} of {}",
            c.at,
            data.len(),
            text.len()
        ));
    }
    Ok(out)
}
// DocObjList's optional JS properties are serialized as class-name/payload
// frames followed by property names, terminated by WORD -1. Preserve framing
// without interpreting or executing an embedded class.
fn skip_list_properties(c: &mut Cursor<'_>) -> Result<(), String> {
    loop {
        match c.u16()? {
            0xffff => return Ok(()),
            5 => {
                let name = c.u16()? as usize;
                c.take(name)?;
                let size = c.u32()? as usize;
                c.take(size)?;
            }
            _ => return Err("unsupported serialized list property type".into()),
        }
        let name = c.u16()? as usize;
        c.take(name)?;
    }
}
/// Text controls 0/1 delimit emphasis; literal markup remains escaped.
fn read_items(
    c: &mut Cursor<'_>,
    text_len: usize,
    start: &mut usize,
    depth: usize,
    budget: &mut usize,
    views: bool,
) -> Result<Vec<Item>, String> {
    if depth > 16 {
        return Err("table nesting limit".into());
    }
    let count = c.u16()? as usize;
    if count > 10000 {
        return Err("rich text object limit".into());
    }
    let mut out = Vec::new();

    for _ in 0..count {
        if *budget == 0 {
            return Err("rich text object limit".into());
        }
        *budget -= 1;
        match c.u16()? {
            1 => {
                let format = c.u16()?;
                let length = c.u32()? as usize;
                let attrs = c.u16()? as usize;
                if attrs > 4096 {
                    return Err("rich text attribute limit".into());
                }
                let mut styles = Vec::new();
                let mut font_attributes = Vec::new();
                let mut embedded = Vec::new();
                for _ in 0..attrs {
                    let attr = c.u16()?;
                    match attr & 255 {
                        9 => {
                            font_attributes.push(styles.len());
                            let header = c.u16()?;
                            let data = c.take((header >> 4) as usize)?;
                            styles.push(if data.len() >= 4 {
                                u32::from_le_bytes(data[..4].try_into().unwrap())
                            } else {
                                0
                            });
                        }
                        8 => {
                            embedded.push((styles.len(), c.u32()? as usize));
                            styles.push(0);
                        }
                        5 if views => {
                            // Native link descriptor: DWORD + 32-byte target.
                            c.take(36)?;
                            styles.push(0);
                        }
                        5 => return Err("rich text linked attribute is not implemented".into()),
                        _ => {
                            c.u32()?;
                            styles.push(0);
                        }
                    }
                }
                if start
                    .checked_add(length)
                    .filter(|n| *n <= text_len)
                    .is_none()
                {
                    return Err("rich text range exceeds field".into());
                }
                let item = Item::Text {
                    format,
                    start: *start,
                    length,
                    styles,
                    font_attributes,
                };
                *start += length;
                // Attribute 8 is followed by a counted object stream, even
                // when the paragraph has no printable text (a picture anchor).
                if embedded.is_empty() {
                    out.push(item);
                } else {
                    let objects = read_items(c, text_len, start, depth + 1, budget, views)?;
                    if objects.iter().any(|o| !matches!(o, Item::Picture { .. })) {
                        return Err("embedded non-picture text object is not implemented".into());
                    }
                    let objects: Vec<_> = objects.into_iter().map(std::sync::Arc::new).collect();
                    let pictures = embedded
                        .into_iter()
                        .map(|(run, index)| {
                            objects
                                .get(index)
                                .cloned()
                                .map(|p| (run, p))
                                .ok_or_else(|| "embedded picture index outside stream".to_string())
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    out.push(Item::Inline {
                        text: Box::new(item),
                        pictures,
                    });
                }
            }
            2 => {
                let width = c.u16()?;
                let height = c.u16()?;
                let flags = c.u16()?;
                let kind = c.u16()?;
                let size = c.u32()? as usize;
                if flags & 0x1000 != 0 {
                    return Err("external rich text picture is not implemented".into());
                }
                if size > crate::db::fields::MAX_FIELD {
                    return Err("rich text picture limit".into());
                }
                out.push(Item::Picture {
                    width,
                    height,
                    flags,
                    kind,
                    data: c.take(size)?.to_vec(),
                });
            }
            3 if views => {
                // DocObjList::Load flags, area, OID array, options.
                // Dynamic attribute lists and optional query/header objects
                // have different serializers; reject them rather than guess.
                let flags = c.u16()?;
                let area = c.u16()?;
                if flags & 0x180 != 0 {
                    return Err("dynamic rich text list is not implemented".into());
                }
                let count = c.u32()? as usize;
                let bytes = c.take(count.checked_mul(4).ok_or("text list size overflow")?)?;
                let ids = bytes.chunks_exact(4)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
                let options = c.u16()?;
                if options & 3 != 0 {
                    return Err("rich text list query/header metadata is not implemented".into());
                }
                if options & 8 != 0 {
                    // Order descriptors: WORD count, ten bytes per entry.
                    let n = c.u16()? as usize;
                    c.take(n.checked_mul(10).ok_or("text list order size overflow")?)?;
                }
                if options & 16 != 0 { skip_list_properties(c)?; }
                out.push(Item::ObjectList { area, ids });
            }
            7 => {
                // Decode the table and its rows.
                let header = c.u32()? as usize;
                if !(4..=65536).contains(&header) {
                    return Err("table header size".into());
                }
                let header = c.take(header)?;
                // Native table format stores zero for the default, otherwise
                // the signed WORD is one greater than the exposed Format.
                let stored_format = i16::from_le_bytes([header[0], header[1]]) as i32;
                let format = if stored_format == 0 { 0 } else { stored_format - 1 };
                let nrows = c.u32()? as usize;
                if nrows > 1000 {
                    return Err("table row limit".into());
                }
                let mut rows = Vec::new();
                let mut total = 0usize;
                for _ in 0..nrows {
                    let n = c.u32()? as usize;
                    if n > 1000 {
                        return Err("table cell limit".into());
                    }
                    let mut cells = Vec::new();
                    for _ in 0..n {
                        let width = c.u16()?;
                        let count = c.u16()? as usize;
                        total = total.checked_add(count).ok_or("table count overflow")?;
                        cells.push(Cell {
                            width,
                            count,
                            borders: 0,
                        });
                    }
                    let style = c.u32()? as usize;
                    if !(6..=65536).contains(&style) {
                        return Err("table row style size".into());
                    }
                    let data = c.take(style)?;
                    let padding = u16::from_le_bytes([data[4], data[5]]);
                    if style > 6 {
                        if style - 6 < (n + 1) / 2 {
                            return Err("truncated table borders".into());
                        }
                        for (i, cell) in cells.iter_mut().enumerate() {
                            cell.borders = (data[6 + i / 2] >> ((i % 2) * 4)) & 15;
                        }
                    }
                    // Row format occupies the first WORD, followed by the
                    // signed left margin and the cell padding, in screen units.
                    let margin = i16::from_le_bytes([data[2], data[3]]);
                    rows.push(Row {
                        cells,
                        padding,
                        margin,
                    });
                }
                let children = read_items(c, text_len, start, depth + 1, budget, views)?;
                if total != children.len() {
                    return Err("table cell object count mismatch".into());
                }
                out.push(Item::Table { format, rows, children });
            }
            kind => return Err(format!("rich text object type {kind} is not implemented")),
        }
    }
    Ok(out)
}
pub fn fragment(text: &str) -> String {
    let mut s = String::new();
    let mut space = false;
    for ch in text.chars() {
        match ch {
            '\0' => s.push_str("<B>"),
            '\x01' => s.push_str("</B>"),
            '\n' => {
                s.push_str("<BR>\n");
                space = true;
                continue;
            }
            '\r' => continue,
            ' ' if space => s.push_str("&nbsp;"),
            '<' => s.push_str("&lt;"),
            '>' => s.push_str("&gt;"),
            '&' => s.push_str("&amp;"),
            '"' => s.push_str("&quot;"),
            ch if ch.is_control() && ch != '\t' => {}
            ch => s.push(ch),
        }
        space = ch == ' ';
    }
    s
}
/// Embedded WMF bitmap records are emitted as BMP without running GDI or an
/// external converter. Vector-only metafiles require a separate renderer.
pub fn picture(item: &Item) -> Result<(&'static str, Vec<u8>), String> {
    let Item::Picture { kind, data, .. } = item else {
        return Err("object is not a picture".into());
    };
    if data.starts_with(b"GIF8") {
        return Ok(("image/gif", data.clone()));
    }
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok(("image/png", data.clone()));
    }
    if data.starts_with(b"\xff\xd8\xff") {
        return Ok(("image/jpeg", data.clone()));
    }
    if data.starts_with(b"BM") {
        return Ok(("image/bmp", data.clone()));
    }
    if *kind != 0 || data.len() < 18 {
        return Err(format!("picture encoding {kind} is not implemented"));
    }
    let u16at = |p| u16::from_le_bytes(data[p..p + 2].try_into().unwrap());
    let u32at = |p| u32::from_le_bytes(data[p..p + 4].try_into().unwrap());
    if !matches!(u16at(0), 1 | 2) || u16at(2) != 9 || u32at(6) as usize * 2 != data.len() {
        return Err("invalid WMF header".into());
    }
    let mut at = 18;
    let mut dib = None;
    while at + 6 <= data.len() {
        let size = (u32at(at) as usize)
            .checked_mul(2)
            .ok_or("WMF size overflow")?;
        if size < 6 || at.checked_add(size).filter(|n| *n <= data.len()).is_none() {
            return Err("invalid WMF record".into());
        }
        let opcode = u16at(at + 4);
        let skip = match opcode {
            0x0b41 => Some(26),
            0x0f43 => Some(28),
            _ => None,
        };
        if let Some(skip) = skip {
            if dib.is_some() {
                return Err("multiple WMF bitmaps require compositing".into());
            }
            dib = Some(
                data.get(at + skip..at + size)
                    .ok_or("truncated WMF bitmap")?,
            );
        }
        at += size;
    }
    if at != data.len() {
        return Err("trailing WMF bytes".into());
    }
    let d = dib.ok_or("vector WMF renderer not implemented")?;
    if d.len() < 40 || u32::from_le_bytes(d[0..4].try_into().unwrap()) != 40 {
        return Err("unsupported DIB header".into());
    }
    let bits = u16::from_le_bytes(d[14..16].try_into().unwrap());
    let compression = u32::from_le_bytes(d[16..20].try_into().unwrap());
    if compression != 0 || !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32) {
        return Err("unsupported DIB compression/depth".into());
    }
    let colors = u32::from_le_bytes(d[32..36].try_into().unwrap()) as usize;
    let colors = if colors == 0 && bits <= 8 {
        1usize << bits
    } else {
        colors
    };
    let pixel_offset = 40usize
        .checked_add(colors.checked_mul(4).ok_or("palette overflow")?)
        .ok_or("palette overflow")?;
    if pixel_offset > d.len() {
        return Err("truncated bitmap palette".into());
    }
    let mut out = b"BM".to_vec();
    out.extend(((d.len() + 14) as u32).to_le_bytes());
    out.extend([0; 4]);
    out.extend(((pixel_offset + 14) as u32).to_le_bytes());
    out.extend(d);
    Ok(("image/bmp", out))
}
