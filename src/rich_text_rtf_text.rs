//! Native text paragraphs exported by STextField.ToStream(..., "RTF").
//! Paragraph breaks, style/group flags and leading-space indents are part of
//! the stored text format, not application-specific XML export conventions.
use super::{picture, row_properties, Item, MAX_OUTPUT};

struct Writer {
    output: String,
    column: usize,
    delimiter: bool,
    style: Option<usize>,
    align: u16,
    indent: usize,
    group: u16,
    unclosed: usize,
}
impl Writer {
    fn new() -> Self {
        Self {
            output: String::new(),
            column: 0,
            delimiter: false,
            style: None,
            align: 0,
            indent: 0,
            group: 1,
            unclosed: 0,
        }
    }
    // Wrap between RTF tokens, never inside a control word or a hex escape.
    fn put(&mut self, token: &str) {
        if self.column + token.len() > 255 {
            self.newline();
        }
        self.output.push_str(token);
        self.column += token.len();
    }
    fn newline(&mut self) {
        if self.column != 0 {
            self.output.push_str("\r\n");
            self.column = 0;
        }
    }
    fn control(&mut self, word: &str) {
        self.put(&format!("\\{word}"));
        self.delimiter = true;
    }
    fn delimit(&mut self) {
        if self.delimiter {
            self.put(" ");
            self.delimiter = false;
        }
    }
    fn literal(&mut self, text: &str) {
        self.delimit();
        self.put(text);
    }
    fn raw(&mut self, token: &str) {
        self.put(token);
        self.delimiter = false;
    }
    fn flush(&mut self) {
        self.delimit();
        self.newline();
    }
    fn block(&mut self, rtf: &str) -> Result<(), String> {
        if self.output.len().saturating_add(rtf.len()) > MAX_OUTPUT {
            return Err("RTF output size limit".into());
        }
        let bytes = rtf.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            let start = at;
            at += 1;
            match bytes[start] {
                b'\r' => continue,
                b'\n' => {
                    self.newline();
                    continue;
                }
                b'\\' => {
                    if bytes.get(at) == Some(&b'\'') {
                        at = (at + 3).min(bytes.len());
                    } else if bytes.get(at).is_some_and(u8::is_ascii_alphabetic) {
                        while bytes.get(at).is_some_and(u8::is_ascii_alphabetic) {
                            at += 1;
                        }
                        if bytes.get(at) == Some(&b'-') {
                            at += 1;
                        }
                        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                            at += 1;
                        }
                    } else if at < bytes.len() {
                        at += 1;
                    }
                }
                _ => {}
            }
            self.put(&rtf[start..at]);
        }
        self.delimiter = false;
        Ok(())
    }
    fn picture(&mut self, part: &Item) -> Result<(), String> {
        let mut output = String::new();
        picture(&mut output, part)?;
        if self.output.len().saturating_add(output.len()) > MAX_OUTPUT {
            return Err("RTF output size limit".into());
        }
        let split = output.find(' ').ok_or("invalid RTF picture header")? + 1;
        self.raw(&output[..split]);
        for b in output[split..].bytes() {
            self.raw(std::str::from_utf8(std::slice::from_ref(&b)).unwrap());
        }
        Ok(())
    }
}

const PARAGRAPH: [&str; 3] = [
    "\\pard\\plain\\f1\\b0\\i0\\ul0\\strike0\\fs18\\cf1",
    "\\pard\\s2\\f3\\b\\i0\\ul0\\strike0\\fs22\\cf1",
    "\\pard\\s3\\f4\\b0\\i0\\ul0\\strike0\\fs20\\cf1",
];

fn header(w: &mut Writer, page: &str) {
    w.put("{\\rtf1\\ansicpg1251 {\\fonttbl ");
    for (i, font) in ["Arial", "Arial", "Arial", "Courier New", "Arial", "Arial"]
        .iter()
        .enumerate()
    {
        w.put(&format!("{{\\f{}\\fnil {font};}}", i + 1));
    }
    w.put("{\\f7\\fmodern MS LineDraw;}}");
    w.newline();
    w.put("{\\stylesheet ");
    for (i, (name, flags, size)) in [
        ("Normal", "\\b0\\i0\\ul0\\strike0", 18),
        ("Normal", "\\b0\\i0\\ul0\\strike0", 18),
        ("Heading", "\\b\\i0\\ul0\\strike0", 22),
        ("Preformat", "\\b0\\i0\\ul0\\strike0", 20),
        ("Hyperlink", "\\b0\\i0\\ul\\strike0", 20),
        ("Context", "\\b0\\i0\\ul\\strike0", 20),
    ]
    .iter()
    .enumerate()
    {
        let style = if i == 0 {
            String::new()
        } else {
            format!("\\s{i}")
        };
        w.put(&format!(
            "{{{style}\\f{}{flags}\\fs{size}\\lang1049 {name};}}",
            i + 1
        ));
    }
    w.put("}{\\colortbl;\\red0\\green0\\blue0;\\red0\\green0\\blue255;\\red0\\green255\\blue0;}");
    w.newline();
    if !page.is_empty() {
        w.put(page);
        w.newline();
    }
    for _ in 0..2 {
        w.put(PARAGRAPH[0]);
        w.delimiter = true;
        w.flush();
    }
}

pub(super) fn render(parts: &[Item], bytes: &[u8], page: &str) -> Result<Vec<u8>, String> {
    let mut w = Writer::new();
    header(&mut w, page);
    render_items(&mut w, parts, bytes, 0)?;
    for _ in 0..=w.unclosed {
        w.raw("}");
    }
    w.newline();
    if w.output.len() > MAX_OUTPUT {
        return Err("RTF output size limit".into());
    }
    Ok(w.output.into_bytes())
}

fn render_items(w: &mut Writer, parts: &[Item], bytes: &[u8], depth: usize) -> Result<(), String> {
    for (index, part) in parts.iter().enumerate() {
        let (paragraph, pictures) = match part {
            Item::Text { .. } => (part, &[][..]),
            Item::Inline { text, pictures } => (text.as_ref(), pictures.as_slice()),
            Item::Table { rows, children, .. } => {
                if depth >= 16 {
                    return Err("RTF table nesting limit".into());
                }
                let width = rows
                    .first()
                    .map(|r| r.cells.iter().map(|c| c.width as u64).sum::<u64>())
                    .unwrap_or(0);
                if width == 0 {
                    return Err("RTF table has zero width".into());
                }
                w.delimit();
                let saved_group = w.group;
                w.group = 1;
                w.style = None;
                let mut at = 0;
                for (row_index, row) in rows.iter().enumerate() {
                    let mut properties = String::new();
                    if depth == 0 && row_index == 0 {
                        properties.push_str("{\\plain");
                    }
                    row_properties(&mut properties, row);
                    if depth == 0 {
                        w.block(&properties)?;
                        w.delimiter = true;
                    }
                    let mut nested = false;
                    for cell in &row.cells {
                        let slice = children
                            .get(at..at + cell.count)
                            .ok_or("RTF table children mismatch")?;
                        nested |= slice.iter().any(|p| matches!(p, Item::Table { .. }));
                        render_items(w, slice, bytes, depth + 1)?;
                        w.control(if depth == 0 { "cell" } else { "nestcell" });
                        at += cell.count;
                    }
                    if depth > 0 {
                        w.raw("{\\*\\nesttableprops");
                        w.block(&properties)?;
                        w.raw("\\nestrow}");
                        w.newline();
                    } else {
                        if nested {
                            w.block(properties.trim_start_matches("{\\plain"))?;
                        }
                        w.control("row");
                        if row_index + 1 == rows.len() {
                            w.raw("}");
                            w.newline();
                        }
                    }
                }
                if at != children.len() {
                    return Err("RTF table has unassigned children".into());
                }
                w.style = None;
                if depth == 0 {
                    w.group = saved_group;
                } else {
                    // Return from a nested row to its containing cell.
                    w.control(&format!("pard\\intbl\\itap{depth}"));
                }
                continue;
            }
            Item::Picture { flags, .. } => {
                w.flush();
                if depth > 0 {
                    w.control(&format!("intbl\\itap{depth}"));
                }
                let align = flags & 3;
                if align != w.align {
                    w.control(["ql", "qr", "qc", "qj"][align as usize]);
                }
                w.delimit();
                w.picture(part)?;
                w.control("par");
                w.flush();
                w.style = None;
                continue;
            }
            Item::ObjectList { .. } => {
                return Err("rich text list rendering is not implemented".into())
            }
        };
        let Item::Text {
            format,
            start,
            length,
            styles,
            ..
        } = paragraph
        else {
            return Err("invalid embedded paragraph".into());
        };
        let text = bytes
            .get(*start..start.checked_add(*length).ok_or("RTF text range")?)
            .ok_or("RTF text range")?;
        w.flush();
        let style = if format & 0x4000 != 0 {
            1
        } else if format & 0x8000 != 0 {
            2
        } else {
            0
        };
        let align = format & 3;
        if w.style != Some(style) {
            w.put(PARAGRAPH[style]);
            w.delimiter = true;
            w.align = 0;
            w.indent = 0;
        }
        if align != w.align {
            w.control(["ql", "qr", "qc", "qj"][align as usize]);
        }
        if (align != 3 || style == 2 || text.first() != Some(&b' ')) && w.indent != 0 {
            w.control("fi0");
            w.indent = 0;
        }
        // High-bit group markers must survive XML/.kod round trips, even
        // though Word normally hides their text.
        if w.group != format >> 15 {
            w.group = format >> 15;
            w.delimit();
            w.raw(&format!("{{\\v #G{}}}", w.group));
        }
        if depth > 0 {
            w.control("intbl");
            if depth > 1 {
                w.control(&format!("itap{depth}"));
            }
        }
        let mut at = 0;
        let mut run = 0;
        let mut paragraph_start = true;
        let mut active = false;
        while at < text.len() {
            let b = text[at];
            at += 1;
            if paragraph_start && b == b' ' && align == 3 && style != 2 {
                let mut count = 1;
                while text.get(at) == Some(&b' ') {
                    at += 1;
                    count += 1;
                }
                w.control(&format!("fi{}", count * 45));
                paragraph_start = false;
                continue;
            }
            paragraph_start = false;
            match b {
                0 => {
                    let flags = styles.get(run).copied().unwrap_or(0);
                    run += 1;
                    if let Some((_, embedded)) = pictures.iter().find(|(i, _)| *i == run - 1) {
                        w.delimit();
                        w.picture(embedded)?;
                        continue;
                    }
                    w.delimit();
                    w.raw("{");
                    w.unclosed += 1;
                    active = true;
                    for (bit, name) in ["b", "i", "ul", "strike"].iter().enumerate() {
                        if flags & (1 << bit) != 0 {
                            w.control(name);
                        }
                    }
                }
                1 => {
                    // Native start/end controls have one active attribute,
                    // not a stack. An unmatched end is the hidden #S marker.
                    if active {
                        w.raw("}");
                        w.unclosed -= 1;
                        active = false;
                    } else {
                        w.raw("{\\v #S}");
                    }
                }
                b'\n' => {
                    w.flush();
                    w.control("par");
                    paragraph_start = true;
                }
                b'\r' => w.literal(" "),
                b'\t' => w.control("tab"),
                b'\\' | b'{' | b'}' => w.literal(&format!("\\{}", b as char)),
                // Preserve the portable rendering of native line drawing;
                // these reserved bytes are not CP1251 letters/punctuation.
                0x83 | 0x85..=0x87 | 0x89..=0x8f => {
                    let ch = match b {
                        0x83 => '-',
                        0x8c => '|',
                        _ => '+',
                    };
                    w.delimit();
                    w.raw(&format!("{{\\f4 {ch}}}"));
                }
                32..=126 => w.literal(std::str::from_utf8(std::slice::from_ref(&b)).unwrap()),
                128..=255 => {
                    const HEX: &[u8; 16] = b"0123456789abcdef";
                    let escaped = [b'\\', b'\'', HEX[(b >> 4) as usize], HEX[(b & 15) as usize]];
                    w.literal(std::str::from_utf8(&escaped).unwrap());
                }
                _ => {}
            }
            if w.output.len() > MAX_OUTPUT {
                return Err("RTF output size limit".into());
            }
        }
        if !text.is_empty() {
            w.flush();
            if depth == 0 || index + 1 < parts.len() {
                w.control("par");
            }
        } else {
            w.flush();
            if index + 1 < parts.len() {
                w.control("par");
            }
        }
        w.style = Some(style);
        w.align = align;
        // The format cache remembers the first source line of this object.
        // Later lines emit their own \fi but do not change that cached value.
        w.indent = if align == 3 && style != 2 {
            text.iter().take_while(|b| **b == b' ').count() * 45
        } else {
            0
        };
    }
    Ok(())
}
