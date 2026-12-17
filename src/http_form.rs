//! Bounded form decoding for the original homepage's URL-encoded/multipart POSTs.
const MAX_FIELDS: usize = 16_384;
pub const MAX_UPLOAD_BODY: usize = 64 * 1024 * 1024;

/// Older clients mix literal Windows-1251 bytes with %HH in the same
/// parameter. Keep the octets intact until percent_decode has the whole
/// value. A lossy UTF-8 conversion here would permanently replace Cyrillic.
pub(crate) fn uri_text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return std::borrow::Cow::Borrowed(s);
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii() {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
    }
    std::borrow::Cow::Owned(out)
}
#[derive(Clone, Debug)]
pub struct Upload {
    pub name: String,
    pub filename: String,
    pub data: Vec<u8>,
}

pub fn upload_route(target: &str) -> bool {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    matches!(path, "/20a" | "/20a/")
        && matches!(
            query.split('&').next(),
            Some("savetempfile" | "regdelo" | "regdoc" | "ispravlenieForm" | "regElectroExecDoc" | "processingEletters")
        )
}

// Both plain forms and uploads use the same MIME framing. A preamble is
// allowed, but a delimiter must begin a line and match the full parameter.
fn multipart_start<'a>(content_type: &str, bytes: &'a [u8]) -> Result<(String, Option<&'a [u8]>), String> {
    let mut params = content_type.split(';').skip(1).filter_map(|s| {
        let (key, val) = s.split_once('=')?;
        key.trim().eq_ignore_ascii_case("boundary").then(|| val.trim())
    });
    let raw = params.next().ok_or("multipart boundary missing")?;
    let boundary = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(raw);
    if params.next().is_some() || boundary.is_empty() || boundary.len() > 70
        || boundary.ends_with(' ')
        || !boundary.bytes().all(|b| b.is_ascii_alphanumeric() || b"'()+_,-./:=? ".contains(&b))
    {
        return Err("invalid multipart boundary".into());
    }
    let marker = format!("--{boundary}");
    let mut cursor = bytes;
    loop {
        if let Some(after) = cursor.strip_prefix(marker.as_bytes()) {
            if let Some(rest) = after.strip_prefix(b"\r\n") {
                return Ok((marker, Some(rest)));
            }
            if cursor.len() == bytes.len() && (after == b"--" || after == b"--\r\n") {
                return Ok((marker, None));
            }
        }
        let n = cursor.windows(2).position(|w| w == b"\r\n")
            .ok_or("multipart opening boundary missing")?;
        // A broken first delimiter must not silently discard field one
        // and make field two look like a valid start of the message.
        if cursor[..n].windows(marker.len()).any(|w| w == marker.as_bytes()) {
            return Err("invalid multipart opening boundary".into());
        }
        cursor = &cursor[n + 2..];
    }
}

// A quoted filename can contain semicolons. Only split parameters outside
// the quotes. Keep the original spelling of legacy Windows paths here.
fn upload_disposition(line: &str) -> Result<(&str, Option<&str>), String> {
    let (kind, mut rest) = line.split_once(';').ok_or("multipart field name missing")?;
    if !kind.trim().eq_ignore_ascii_case("form-data") {
        return Err("invalid multipart disposition".into());
    }
    let (mut field, mut file) = (None, None);
    while !rest.trim().is_empty() {
        let (key, raw) = rest.split_once('=').ok_or("invalid multipart parameter")?;
        let key = key.trim();
        if key.is_empty() || key.contains([';', '"']) {
            return Err("invalid multipart parameter".into());
        }
        let raw = raw.trim_start();
        let value;
        if let Some(quoted) = raw.strip_prefix('"') {
            let mut escaped = false;
            let end = quoted.bytes().position(|b| {
                let close = !escaped && b == b'"';
                escaped = !escaped && b == b'\\';
                close
            }).ok_or("invalid multipart quoting")?;
            value = &quoted[..end];
            let tail = quoted[end + 1..].trim_start();
            rest = if tail.is_empty() {
                tail
            } else {
                tail.strip_prefix(';').ok_or("invalid multipart quoting")?
            };
        } else {
            let (token, tail) = raw.split_once(';').unwrap_or((raw, ""));
            value = token.trim_end();
            if value.is_empty() || value.contains([' ', '\t', '"']) {
                return Err("invalid multipart parameter".into());
            }
            rest = tail;
        }
        let slot = if key.eq_ignore_ascii_case("name") {
            &mut field
        } else if key.eq_ignore_ascii_case("filename") {
            &mut file
        } else {
            continue;
        };
        if slot.replace(value).is_some() {
            return Err("duplicate multipart parameter".into());
        }
    }
    Ok((field.ok_or("multipart field name missing")?, file))
}

/// Split multipart data as bytes. File bodies must never pass through a text decoder.
pub fn decode_request(
    target: &str,
    content_type: &str,
    bytes: &[u8],
) -> Result<(Vec<(String, String)>, Vec<Upload>), String> {
    if !upload_route(target)
        || !content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("multipart/form-data")
    {
        return decode_for(target, content_type, bytes).map(|f| (f, Vec::new()));
    }
    if bytes.len() > MAX_UPLOAD_BODY {
        return Err("upload body limit (64 MiB)".into());
    }
    let (marker, parts) = multipart_start(content_type, bytes)?;
    let Some(mut rest) = parts else { return Ok((Vec::new(), Vec::new())); };
    let marker = format!("\r\n{marker}").into_bytes();
    let delimiter = memchr::memmem::Finder::new(&marker);
    let command = target.split_once('?').unwrap().1.split('&').next().unwrap();
    let mut fields = Vec::new();
    let mut uploads: Vec<Upload> = Vec::new();
    loop {
        let end = rest
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or("multipart headers missing")?;
        if end > 4096 {
            return Err("multipart header limit".into());
        }
        let headers = text(&rest[..end]);
        let disposition = headers
            .split("\r\n")
            .find_map(|h| {
                h.split_once(':')
                    .filter(|(k, _)| k.eq_ignore_ascii_case("content-disposition"))
                    .map(|(_, v)| v.trim())
            })
            .ok_or("multipart disposition missing")?;
        let (name, file_name) = upload_disposition(disposition)?;
        let body = &rest[end + 4..];
        // A ZIP may contain the boundary text followed by ordinary data.
        // Only a full delimiter line ends the part. Candidates cannot
        // overlap: the validated boundary contains neither CR nor LF.
        let end = delimiter
            .find_iter(body)
            .find(|&i| {
                let tail = &body[i + marker.len()..];
                tail.starts_with(b"\r\n") || tail == b"--" || tail.starts_with(b"--\r\n")
            })
            .ok_or("multipart closing boundary missing")?;
        let value = &body[..end];
        if let Some(filename) = file_name {
            if !filename.is_empty() {
                let allowed = match command {
                    "ispravlenieForm" => name == "filekod",
                    "processingEletters" => name == "pdffile" && !value.is_empty(),
                    "regElectroExecDoc" => matches!(name, "att_data_path_0" | "att_data_path_1" | "att_data_path_2" | "att_data_path_3" | "att_data_path_4" | "att_data_path_5"),
                    _ => name == "datum",
                };
                if !allowed
                    || uploads.iter().any(|f| f.name == name) && !crate::vm::kod_restore::is_route(target)
                    || fields.iter().any(|(k, _)| k == name)
                {
                    return Err("invalid or repeated upload field".into());
                }
                uploads.push(Upload {
                    name: name.into(),
                    filename: filename.rsplit(['/', '\\']).next().unwrap_or(filename).chars().filter(|c| !c.is_control()).take(240).collect(),
                    data: value.to_vec(),
                });
            } else if !value.is_empty() {
                return Err("unnamed file payload".into());
            }
        } else {
            if uploads.iter().any(|f| f.name == name) {
                return Err("repeated upload field".into());
            }
            add(&mut fields, name.into(), text(value), command)?;
        }
        rest = &body[end + marker.len()..];
        if rest == b"--" || rest == b"--\r\n" {
            break;
        }
        rest = rest
            .strip_prefix(b"\r\n")
            .ok_or("invalid multipart boundary suffix")?;
    }
    Ok((fields, uploads))
}
fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap_or_else(|_| crate::db::decode(bytes))
}
fn add(
    out: &mut Vec<(String, String)>,
    key: String,
    value: String,
    command: &str,
) -> Result<(), String> {
    if out.len() >= MAX_FIELDS
        || key.is_empty()
        || key.len() > 256
        || key.chars().any(char::is_control)
        || value.len() > 65536
    {
        return Err("form field limit/invalid name".into());
    }
    if let Some((_, previous)) = out.iter_mut().find(|(k, _)| *k == key) {
        // The native all-settings form repeats this hidden marker.
        if command=="adminsettings" && key=="clear_mark_1" && *previous==value {return Ok(());}
        // The registry's Word download page repeats the two hidden options
        // from the filter. A conflicting option or a repeated registry ID is
        // still ambiguous, including on other forms that use these names.
        if command.eq_ignore_ascii_case("convertToExcel")
            && matches!(key.as_str(), "limitrezult" | "nocache")
            && *previous == value
        {
            return Ok(());
        }
        // The electronic letter search sends a hidden case number followed
        // by the editable control. The latter also clears a previous filter.
        if command.eq_ignore_ascii_case("processingEletters") && key == "nm_case_number" {
            *previous = value;
            return Ok(());
        }
        // Native statistical-card fragments repeat these hidden controls.
        // A differing object/mode remains an ambiguous request.
        if matches!(command, "statcard171" | "statcard111")
            && matches!(key.as_str(), "mode" | "numofstatcard")
            && (*previous == value || key=="mode" && value=="0" && previous.parse::<u8>().is_ok_and(|n| n<=2)) {
            return Ok(());
        }
        // The native registration templates emit an initial hidden value and
        // then the current value again near the participant/document controls.
        if matches!(command, "regdelo" | "regdoc")
            && matches!(
                key.as_str(),
                "inp_number" | "b61" | "b409" | "numdoc" | "oid_jmail"
            )
        {
            *previous = value;
            return Ok(());
        }
        // Native multi-selection controls submit several values of one field.
        // Keep command/control parameters singular.
        let attribute = key.strip_prefix('a').and_then(|s| s.split_once("attr"));
        let category = command == "raspredkategory"
            && key.parse::<u32>().is_ok_and(|n| n != 0)
            && key.bytes().all(|c| c.is_ascii_digit())
            && value.parse::<u32>().is_ok_and(|n| n != 0)
            && previous
                .split(';')
                .all(|v| v.parse::<u32>().is_ok_and(|n| n != 0));
        let vacation = matches!(command, "makeVacation" | "newJudAndHoliday")
            && matches!(key.as_str(), "nm_numdoc" | "nm_deldoc")
            && value.parse::<u32>().is_ok_and(|n| n != 0)
            && previous
                .split(';')
                .all(|v| v.parse::<u32>().is_ok_and(|n| n != 0));
        let user_groups = command == "users"
            && key == "grp"
            && value.parse::<u32>().is_ok_and(|n| n != 0)
            && previous
                .split(';')
                .all(|v| v.parse::<u32>().is_ok_and(|n| n != 0));
        // Archive selection emits one hidden/checkbox field per object.
        // Its KS handlers consume the selected OIDs as a semicolon list.
        let archive_objects = command == "arx"
            && key == "nm_cases"
            && value.parse::<u32>().is_ok_and(|n| n != 0)
            && previous
                .split(';')
                .all(|v| v.parse::<u32>().is_ok_and(|n| n != 0));
        // Label controls identify the party type in the name and submit
        // zero-based participant indices. The stock KS consumes a ';' list.
        let sticker_parties = command.eq_ignore_ascii_case("sticker")
            && key.strip_prefix('a').and_then(|s| s.strip_suffix('s'))
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u32>().is_ok_and(|n| n != 0))
            && value.parse::<u32>().is_ok()
            && previous.split(';').all(|s| s.parse::<u32>().is_ok());
        let stat_attribute = matches!(command,"statcard171"|"statcard111") && key.strip_prefix('a').is_some_and(|s|{
            let digits=s.bytes().take_while(u8::is_ascii_digit).count();
            digits>0 && matches!(&s[digits..], ""|"date"|"double"|"event")
        });
        let postal_previous = command.eq_ignore_ascii_case("regletters")
            && matches!(key.as_str(), "prev_number_month" | "prev_number_first" | "prev_number_last");
        let settings_multi = command == "adminsettings" && (
            matches!(key.as_str(), "stat_novisible" | "contr_novisible")
            || ["select_", "selectmonth_", "nm_audio_years_", "nm_audio_months_"].iter().any(|prefix| {
                key.strip_prefix(prefix).is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
            })
        ) && !value.is_empty() && !value.contains(';');
        let find_attribute = command.eq_ignore_ascii_case("find")
            && key.strip_prefix('a').is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            && value.parse::<u32>().is_ok_and(|n| n != 0)
            && previous.split(';').all(|s| s.is_empty() || s.parse::<u32>().is_ok_and(|n| n != 0));
        let judge_blocking = command == "RaspredSettingsBlockedInnForJudges"
            && matches!(key.as_str(), "nm__judge_inn" | "nm__judge_orgname");
        let multi = judge_blocking || sticker_parties || find_attribute || settings_multi || postal_previous || stat_attribute || category
            || vacation
            || user_groups
            || archive_objects
            || key == "tipdoc"
            || key == "prevdoc"
                && value.parse::<u32>().is_ok_and(|n| n != 0)
                && previous
                    .split(';')
                    .all(|s| s.parse::<u32>().is_ok_and(|n| n != 0))
            || key == "nm_column" && value.bytes().all(|b| b.is_ascii_digit()) && !value.is_empty()
            || attribute.is_some_and(|(area, field)| {
                !area.is_empty()
                    && area.bytes().all(|c| c.is_ascii_digit())
                    && (field == "oid"
                        || !field.is_empty() && field.bytes().all(|c| c.is_ascii_digit()))
            });
        if !multi {
            if command=="adminsettings" && key=="nm__ids"
                && previous.len()+value.len()+1<=65536
                && value.parse::<u32>().is_ok() && previous.split(';').all(|s|s.parse::<u32>().is_ok()) {
                previous.push(';'); previous.push_str(&value); return Ok(());
            }
            return Err("repeated control parameter".into());
        }
        if previous.len() + value.len() + 1 > 65536 {
            return Err("form field value limit".into());
        }
        // A hidden empty control precedes a checked statistical-card checkbox.
        // Native KS receives the selected value without a leading separator.
        if (stat_attribute || find_attribute) && previous.is_empty() {
            *previous = value;
            return Ok(());
        }
        previous.push(';');
        previous.push_str(&value);
        return Ok(());
    }
    out.push((key, value));
    Ok(())
}
pub fn decode_for(
    target: &str,
    content_type: &str,
    bytes: &[u8],
) -> Result<Vec<(String, String)>, String> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let command = if query.is_empty() {
        path.rsplit('/').next().unwrap_or("")
    } else {
        query.split('&').next().unwrap_or("")
    };
    let command = crate::server::percent_decode(command.strip_suffix('=').unwrap_or(command))?;
    if bytes.len() > 1024 * 1024 {
        return Err("form body limit".into());
    }
    let kind = content_type.split(';').next().unwrap_or("").trim();
    let mut out = Vec::new();
    if kind.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        for pair in uri_text(bytes).split('&').filter(|s| !s.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            add(
                &mut out,
                crate::server::percent_decode(&k.replace('+', " "))?,
                crate::server::percent_decode(&v.replace('+', " "))?,
                &command,
            )?;
        }
    } else if kind.eq_ignore_ascii_case("multipart/form-data") {
        let (marker, parts) = multipart_start(content_type, bytes)?;
        let Some(parts) = parts else { return Ok(out); };
        let body = text(parts);
        let mut rest = body.as_str();
        loop {
            let (headers, part) = rest
                .split_once("\r\n\r\n")
                .ok_or("multipart headers missing")?;
            if headers.len() > 4096 {
                return Err("multipart header limit".into());
            }
            let disposition = headers
                .split("\r\n")
                .find_map(|h| {
                    h.split_once(':')
                        .filter(|(k, _)| k.eq_ignore_ascii_case("content-disposition"))
                        .map(|(_, v)| v.trim())
                })
                .ok_or("multipart disposition missing")?;
            if !disposition.starts_with("form-data;") || disposition.contains("filename=") {
                return Err("file uploads are not implemented".into());
            }
            let name = disposition
                .split(';')
                .skip(1)
                .find_map(|p| p.trim().strip_prefix("name="))
                .and_then(|s| s.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
                .ok_or("multipart field name missing")?;
            let (value, next) = part
                .split_once(&format!("\r\n{marker}"))
                .ok_or("multipart closing boundary missing")?;
            add(&mut out, name.into(), value.into(), &command)?;
            if next == "--" || next == "--\r\n" {
                break;
            }
            rest = next
                .strip_prefix("\r\n")
                .ok_or("invalid multipart boundary suffix")?;
        }
    } else {
        return Err("POST content type is not implemented".into());
    }
    Ok(out)
}
