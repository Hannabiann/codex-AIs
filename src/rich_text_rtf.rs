//! RTF export of decoded native text objects. Unsupported structures fail before
//! output publication; they are never silently flattened or omitted.
use super::{items, Item, Row};
use crate::{db::fields::Field, document};
use std::fmt::Write;
#[path = "rich_text_gif.rs"]
mod gif_picture;
#[path = "rich_text_rtf_text.rs"]
mod text_document;

const MAX_OUTPUT: usize = 64 * 1024 * 1024;

fn row_properties(out: &mut String, row: &Row) {
    write!(
        out,
        "\\trowd\\trgaph{}\\trleft{}",
        row.padding as u32 * 15,
        row.margin as i32 * 15
    )
    .unwrap();
    let mut end = row.margin as i64 * 15;
    for cell in &row.cells {
        end += cell.width as i64 * 15;
        for (bit, side) in ["t", "l", "b", "r"].iter().enumerate() {
            if cell.borders & (1 << bit) != 0 {
                write!(out, "\\clbrdr{side}\\brdrs\\brdrw").unwrap();
            }
        }
        write!(out, "\\cellx{end}").unwrap();
    }
}

fn picture(out: &mut String, part: &Item) -> Result<(), String> {
    let Item::Picture {
        width,
        height,
        kind,
        data,
        ..
    } = part
    else {
        return Err("invalid embedded picture".into());
    };
    let converted;
    let mut pixel_width = *width;
    let mut pixel_height = *height;
    let (encoding, payload) = if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        (converted, pixel_width, pixel_height) = gif_picture::png(data)?;
        ("pngblip", converted.as_slice())
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("pngblip", data.as_slice())
    } else if data.starts_with(b"\xff\xd8\xff") {
        ("jpegblip", data.as_slice())
    } else if data.starts_with(b"BM") && data.len() >= 54 {
        ("dibitmap0", &data[14..])
    } else if *kind == 0
        && data.len() >= 18
        && matches!(u16::from_le_bytes([data[0], data[1]]), 1 | 2)
        && data[2..4] == [9, 0]
    {
        ("wmetafile8", data.as_slice())
    } else {
        return Err(format!("RTF picture format {kind} is not supported"));
    };
    if payload.len() > MAX_OUTPUT.saturating_sub(out.len()) / 2 {
        return Err("RTF output size limit".into());
    }
    let (source_width, source_height, scale) = if encoding == "wmetafile8" {
        // Mapping mode 8 stores the source extent in hundredths of a mm.
        // Picture metadata and the RTF goal extent use 96 dpi pixels/twips.
        (
            *width as u32 * 2540 / 96,
            *height as u32 * 2540 / 96,
            "\\picscalex100\\picscaley100",
        )
    } else {
        (pixel_width as u32, pixel_height as u32, "")
    };
    write!(
        out,
        "{{\\pict\\{encoding}{scale}\\picw{source_width}\\pich{source_height}\\picwgoal{}\\pichgoal{} ",
        *width as u32 * 15,
        *height as u32 * 15
    )
    .unwrap();
    for b in payload {
        write!(out, "{b:02X}").unwrap();
    }
    out.push('}');
    Ok(())
}

pub fn rtf(field: &Field, page: &str) -> Result<Vec<u8>, String> {
    let bytes = document::bytes(field)?;
    if document::has_rtf_header(bytes) {
        return Ok(bytes.to_vec());
    }
    if page.len() > 4096
        || !page
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"\\ -\r\n".contains(&c))
    {
        return Err("Invalid RTF page properties".into());
    }
    text_document::render(&items(field)?, bytes, page)
}
