//! KS PictureObject and Picture. Size in the document is independent of
//! raster resolution. Decoding never invokes a program or the OS renderer.
use super::{Fault, InputStream, Object, Runtime, Value};
use crate::rich_text::Item;
use std::{cell::RefCell, collections::HashMap, rc::Rc};

fn readonly(fields: HashMap<String, Value>) -> Value {
    Value::ReadOnlyObject(Rc::new(RefCell::new(fields)))
}

pub(super) fn object(item: &Item) -> Result<Value, Fault> {
    let Item::Picture {
        width,
        height,
        flags,
        ..
    } = item
    else {
        return Err(Fault::api(7002, ""));
    };
    // Keep unsupported vector art inspectable even when a bitmap encoder is
    // unavailable. Only access to a raster method requires a rendered image.
    let data = match crate::rich_text::picture(item) {
        Ok((_, raw)) => InputStream::value(&raw),
        Err(reason) => Value::Unavailable(reason),
    };
    let picture = readonly(HashMap::from([
        ("\0typename".into(), Value::String("Picture".into())),
        ("\0image".into(), data),
        ("Width".into(), Value::integer(i64::from(*width))),
        ("Height".into(), Value::integer(i64::from(*height))),
        ("Transparent".into(), Value::Bool(flags & 4 != 0)),
    ]));
    Ok(readonly(HashMap::from([
        ("\0typename".into(), Value::String("PictureObject".into())),
        ("Image".into(), picture),
        ("Type".into(), Value::integer(2)),
        ("Format".into(), Value::integer(i64::from(*flags))),
    ])))
}
pub(super) fn handle(value: &Value) -> Value {
    if let Value::ReadOnlyObject(o) = value {
        if o.borrow().contains_key("\0image") {
            return readonly(o.borrow().clone());
        }
    }
    value.clone()
}
pub(super) fn method(object: &Object, key: &str) -> Option<Value> {
    if matches!(key, "nBits" | "toGIF" | "toJPEG") && object.borrow().contains_key("\0image") {
        return Some(Value::Native(format!("picture.{key}")));
    }
    None
}

fn u16at(b: &[u8], at: usize) -> Result<u16, Fault> {
    Ok(u16::from_le_bytes(
        b.get(at..at + 2)
            .ok_or("Incomplete image")?
            .try_into()
            .unwrap(),
    ))
}
fn u32at(b: &[u8], at: usize) -> Result<u32, Fault> {
    Ok(u32::from_le_bytes(
        b.get(at..at + 4)
            .ok_or("Incomplete image")?
            .try_into()
            .unwrap(),
    ))
}
// A GIF block boundary does not end a phrase. Use one LZW dictionary
// across all interlace passes. A clear code resets the width immediately.
fn gif_codes(pixels: &[u8], minimum: u8) -> Result<Vec<u8>, Fault> {
    let Some((&first, rest)) = pixels.split_first() else {
        return Err(Fault::api(7002, ""));
    };
    let clear = 1u16 << minimum;
    let mut next = clear + 2;
    let mut width = minimum + 1;
    let mut dict = HashMap::<(u16, u8), u16>::with_capacity(4096);
    let mut result = Vec::with_capacity(pixels.len());
    let mut bits = 0u32;
    let mut count = 0u8;
    let mut emit = |word: u16, width: u8| {
        bits |= u32::from(word) << count;
        count += width;
        while count >= 8 {
            result.push(bits as u8);
            bits >>= 8;
            count -= 8;
        }
    };
    emit(clear, width);
    let mut phrase = u16::from(first);
    for &b in rest {
        if let Some(&code) = dict.get(&(phrase, b)) {
            phrase = code;
            continue;
        }
        emit(phrase, width);
        if next == 1 << width && width < 12 {
            width += 1;
        }
        if next < 4096 {
            dict.insert((phrase, b), next);
            next += 1;
        } else {
            emit(clear, width);
            dict.clear();
            next = clear + 2;
            width = minimum + 1;
        }
        phrase = u16::from(b);
    }
    emit(phrase, width);
    if next == 1 << width && width < 12 {
        width += 1;
    }
    emit(clear + 1, width);
    if count != 0 {
        result.push(bits as u8);
    }
    Ok(result)
}
struct Bitmap<'a> {
    data: &'a [u8],
    palette: &'a [u8],
    width: u16,
    height: u16,
    bits: u16,
    stride: usize,
    reverse: bool,
}
impl<'a> Bitmap<'a> {
    fn new(raw: &'a [u8]) -> Result<Self, Fault> {
        if !raw.starts_with(b"BM")
            || u32at(raw, 14)? < 40
            || u16at(raw, 26)? != 1
            || u32at(raw, 30)? != 0
        {
            return Err("Unsupported bitmap compression or header".into());
        }
        let start = u32at(raw, 10)? as usize;
        let palette = 14usize
            .checked_add(u32at(raw, 14)? as usize)
            .ok_or("Bitmap header size")?;
        let width = u16::try_from(u32at(raw, 18)?).map_err(|_| "Bitmap width")?;
        let rows = u32at(raw, 22)? as i32;
        let height = u16::try_from(rows.unsigned_abs()).map_err(|_| "Bitmap height")?;
        let bits = u16at(raw, 28)?;
        if width == 0
            || height == 0
            || !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32)
            || usize::from(width) * usize::from(height) > 16 * 1024 * 1024
        {
            return Err("Unsupported bitmap dimensions or depth".into());
        }
        let stride = (usize::from(width) * usize::from(bits)).div_ceil(32) * 4;
        let data = raw
            .get(start..)
            .and_then(|r| r.get(..stride * usize::from(height)))
            .ok_or("Truncated bitmap")?;
        let palette = raw.get(palette..start).ok_or("Invalid bitmap palette")?;
        if bits <= 8
            && (palette.is_empty() || palette.len() % 4 != 0 || palette.len() > (4usize << bits))
        {
            return Err("Invalid bitmap palette size".into());
        }
        Ok(Self {
            data,
            palette,
            width,
            height,
            bits,
            stride,
            reverse: rows > 0,
        })
    }
    fn line(&self, y: u16) -> &[u8] {
        let index = if self.reverse { self.height - y - 1 } else { y };
        let start = usize::from(index) * self.stride;
        &self.data[start..start + self.stride]
    }
    fn index(&self, row: &[u8], x: usize) -> Result<u8, Fault> {
        let b = match self.bits {
            1 => (row[x / 8] >> (7 - x % 8)) & 1,
            4 => (row[x / 2] >> (4 * (1 - x % 2))) & 15,
            8 => row[x],
            _ => return Err("Indexed bitmap expected".into()),
        };
        if usize::from(b) * 4 >= self.palette.len() {
            return Err("Unknown bitmap palette index".into());
        }
        Ok(b)
    }
    fn gif(&self, transparent: bool) -> Result<Vec<u8>, Fault> {
        if self.bits > 8 {
            return Err(Fault::api(7002, "GIF requires a palette"));
        }
        let mut pixels = Vec::with_capacity(usize::from(self.width) * usize::from(self.height));
        // Native GIFs are interlaced. Preserve palette order, including
        // unused slots, and use the white entry for a transparent background.
        for (start, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
            for y in (start..self.height).step_by(step) {
                let row = self.line(y);
                for x in 0..usize::from(self.width) {
                    pixels.push(self.index(row, x)?);
                }
            }
        }
        let mut out = if transparent {
            b"GIF89a".to_vec()
        } else {
            b"GIF87a".to_vec()
        };
        out.extend(self.width.to_le_bytes());
        out.extend(self.height.to_le_bytes());
        let background = self
            .palette
            .chunks_exact(4)
            .position(|rgb| rgb[..3] == [255; 3])
            .unwrap_or(0) as u8;
        let bits = self.bits as u8;
        out.extend([0xe0 | (bits - 1), background, 0]);
        for i in 0..1usize << bits {
            let c = self.palette.get(i * 4..i * 4 + 3).unwrap_or(&[0; 3]);
            out.extend([c[2], c[1], c[0]]);
        }
        if transparent {
            out.extend([0x21, 0xf9, 4, 1, 0, 0, background, 0]);
        }
        out.extend([0x2c, 0, 0, 0, 0]);
        out.extend(self.width.to_le_bytes());
        out.extend(self.height.to_le_bytes());
        out.extend([0x40, bits.max(2)]);
        let compressed = gif_codes(&pixels, bits.max(2))?;
        for block in compressed.chunks(254) {
            out.push(block.len() as u8);
            out.extend(block);
        }
        out.extend([0, 0x3b]);
        Ok(out)
    }
    fn jpeg(&self, quality: u8) -> Result<Vec<u8>, Fault> {
        let mut pixels = Vec::with_capacity(usize::from(self.width) * usize::from(self.height) * 3);
        for y in 0..self.height {
            let row = self.line(y);
            for x in 0..usize::from(self.width) {
                let bgr = match self.bits {
                    1 | 4 | 8 => &self.palette[usize::from(self.index(row, x)?) * 4..],
                    16 => {
                        let word = u16at(row, 2 * x)?;
                        for shift in [0, 5, 10] {
                            let c = (word >> shift) & 31;
                            pixels.push(((c << 3) | (c >> 2)) as u8);
                        }
                        continue;
                    }
                    24 => &row[x * 3..],
                    32 => &row[x * 4..],
                    _ => return Err("Unsupported JPEG input".into()),
                };
                pixels.extend(&bgr[..3]);
            }
        }
        let mut out = Vec::new();
        jpeg_encoder::Encoder::new(&mut out, quality)
            .encode(
                &pixels,
                self.width,
                self.height,
                jpeg_encoder::ColorType::Bgr,
            )
            .map_err(|e| e.to_string())?;
        Ok(out)
    }
}
impl Runtime<'_> {
    pub(super) fn picture_method(
        &mut self,
        method: &str,
        receiver: Option<Value>,
        args: &[Value],
    ) -> Result<Value, Fault> {
        let Some(Value::ReadOnlyObject(handle)) = receiver else {
            return Err(Fault::api(7002, ""));
        };
        let bytes = match handle.borrow().get("\0image") {
            Some(Value::ReadStream(s)) => s.clone(),
            Some(Value::Unavailable(e)) => return Err(e.clone().into()),
            _ => return Err(Fault::api(7002, "")),
        };
        let b = bytes.borrow();
        let raw = &b.data;
        let gif = raw.starts_with(b"GIF8");
        let jpeg = raw.starts_with(b"\xff\xd8\xff");
        if method == "picture.nBits" {
            let n = if gif {
                u16::from(raw.get(10).ok_or("Incomplete GIF")? & 7) + 1
            } else if jpeg {
                24
            } else if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
                match raw.get(25) {
                    Some(0 | 3) => 8,
                    _ => 24,
                }
            } else {
                Bitmap::new(raw)?.bits
            };
            return Ok(Value::integer(i64::from(n)));
        }
        let output = match method {
            "picture.toGIF" if gif => raw.to_vec(),
            "picture.toJPEG" if jpeg => raw.to_vec(),
            "picture.toGIF" => Bitmap::new(raw)?.gif(args.first().is_some_and(Value::truth))?,
            "picture.toJPEG" => Bitmap::new(raw)?.jpeg(75)?,
            _ => return Err(Fault::api(7010, "")),
        };
        drop(b);
        self.write_transfer(&Value::HttpOutput, &output)?;
        Ok(Value::Null)
    }
}
