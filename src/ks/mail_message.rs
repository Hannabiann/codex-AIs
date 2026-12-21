//! Message content and attachment I/O. Outgoing files are references until
//! Send. GetNFiles / SaveFile address the separate received MIME parts.
use super::*;
use mailparse::MailHeaderMap;
use std::io::Read;

#[derive(Default)]
pub(super) struct Letter {
    pub(super) received: bool,
    from: String,
    to: String,
    pub(super) subject: String,
    pub(super) text: String,
    pub(super) delivery: Option<usize>,
    cc: Vec<String>,
    bcc: Vec<String>,
    outgoing: Vec<String>,
    pub(super) incoming: Vec<(String, Vec<u8>)>,
    // Headers is a regular, mutable KS Object for user-supplied fields.
    // Even received messages expose an initially empty Headers object.
    pub(super) headers: Object,
}

impl Letter {
    pub(super) fn new() -> Self {
        Self {
            headers: Rc::new(RefCell::new(object_slots::empty())),
            ..Default::default()
        }
    }
}

fn field(args: &[Value]) -> Result<String> {
    args.first()
        .map(text)
        .transpose()
        .map(Option::unwrap_or_default)
}
fn file_error(_: std::io::Error) -> Fault {
    Fault::api(668, "Mail attachment I/O error")
}
pub(super) fn too_long() -> Fault {
    Fault::api(609, "Object is too long")
}
pub(super) fn push(bytes: &mut Vec<u8>, part: &[u8]) -> Result<()> {
    if bytes.len().saturating_add(part.len()) > wire::MAX_FILE {
        return Err(too_long());
    }
    bytes.extend_from_slice(part);
    Ok(())
}
fn encode(s: &str) -> Result<Vec<u8>> {
    // KS strings can already contain a byte string produced by VirtualText.
    let (b, _, bad) = encoding_rs::WINDOWS_1251.encode(s);
    if bad {
        return Err(mismatch());
    }
    Ok(b.into_owned())
}
fn clean_field(s: &str) -> Result<()> {
    if s.chars().any(char::is_control) {
        return Err(mismatch());
    }
    Ok(())
}
fn filename(s: &str) -> Result<&str> {
    let name = s.rsplit(['/', '\\']).next().unwrap_or_default();
    clean_field(name)?;
    if name.is_empty() || name.contains(['"', ':']) || name == "." || name == ".." {
        return Err(mismatch());
    }
    Ok(name)
}
fn append_encoded(target: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    for chunk in bytes.chunks(57 * 256) {
        crate::execution::check()?;
        let b64 = base64::encode_bytes(chunk)?;
        for row in b64.as_bytes().chunks(76) {
            push(target, row)?;
            push(target, b"\r\n")?;
        }
    }
    Ok(())
}
fn read_file(input: &mut std::fs::File, target: &mut Vec<u8>) -> Result<()> {
    let meta = input.metadata().map_err(file_error)?;
    if !meta.is_file() || meta.len() > wire::MAX_FILE as u64 {
        return Err(too_long());
    }
    let mut buf = vec![0; 57 * 256];
    loop {
        crate::execution::check()?;
        let mut used = 0;
        while used < buf.len() {
            let n = input.read(&mut buf[used..]).map_err(file_error)?;
            if n == 0 {
                break;
            }
            used += n;
        }
        if used == 0 {
            break;
        }
        append_encoded(target, &buf[..used])?;
        if used < buf.len() {
            break;
        }
    }
    Ok(())
}
fn append_file(rt: &Runtime<'_>, path: &str, body: &mut Vec<u8>) -> Result<()> {
    let (source, log) = rt.mail_path(path, false)?;
    let _guard = log.then(crate::runtime_logs::write_guard);
    let mut file = std::fs::File::open(source).map_err(file_error)?;
    drop(_guard);
    read_file(&mut file, body)
}

impl Letter {
    pub(super) fn contains(key: &str) -> bool {
        matches!(
            key,
            "From"
                | "To"
                | "Subject"
                | "Text"
                | "Headers"
                | "AttachFile"
                | "DeleteFiles"
                | "GetNFiles"
                | "GetNameFile"
                | "SaveFile"
                | "AddCcRecipient"
                | "DeleteCcRecipient"
                | "AddBccRecipient"
                | "DeleteBccRecipient"
        )
    }
    pub(super) fn get(&self, key: &str) -> Result<Value> {
        Ok(match key {
            "From" => string(&self.from),
            "To" => string(&self.to),
            "Subject" => string(&self.subject),
            "Text" => string(&self.text),
            "Headers" => Value::Object(self.headers.clone()),
            _ => Value::Null,
        })
    }
    pub(super) fn set(&mut self, key: &str, value: Value) -> Result<()> {
        let to = match key {
            "From" => &mut self.from,
            "To" => &mut self.to,
            "Subject" => &mut self.subject,
            "Text" => &mut self.text,
            _ => return Err(unknown()),
        };
        *to = text(&value)?;
        Ok(())
    }
    pub(super) fn check_delivery(&self, rt: &Runtime<'_>, config: &network::Config) -> Result<()> {
        let denied = || Fault::api(668, "Exchange message outside authorized delivery");
        let [path] = self.outgoing.as_slice() else {
            return Err(denied());
        };
        let (source, _) = rt.mail_path(path, false)?;
        if self.from != config.mail.from
            || !config.recipients.contains(&self.to)
            || !self.cc.is_empty()
            || !self.bcc.is_empty()
            || self.received
            || self.headers.borrow().keys().any(|k| !k.starts_with('\0'))
            || !self.text.contains(mail::MARKER)
            || source.parent() != rt.exchange_access.work.as_deref()
            || !source
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(packet_name)
        {
            return Err(denied());
        }
        Ok(())
    }
    pub(super) fn call(
        &mut self,
        rt: &mut Runtime<'_>,
        key: &str,
        args: &[Value],
    ) -> Result<Value> {
        match key {
            "AttachFile" => {
                let name = field(args)?;
                if !name.is_empty() {
                    filename(&name)?;
                    if self.outgoing.len() >= 128 {
                        return Err(too_long());
                    }
                    self.outgoing.push(name);
                }
            }
            "DeleteFiles" => self.outgoing.clear(),
            "GetNFiles" => return Ok(Value::integer(self.incoming.len() as i64)),
            "GetNameFile" => {
                let i = stream_read::integer(args)?;
                if i <= 0 || i as usize > self.incoming.len() + 1 {
                    return Ok(Value::Null);
                }
                let (name, _) = self.incoming.get(i as usize - 1).ok_or_else(too_long)?;
                return Ok(string(name));
            }
            "SaveFile" => {
                let i = stream_read::integer(args)?;
                let path = field(&args[1..])?;
                let Some((_, data)) = i.checked_sub(1).and_then(|j| self.incoming.get(j as usize))
                else {
                    return Ok(Value::integer(0));
                };
                let (dest, log) = rt.mail_path(&path, true)?;
                if rt.in_exchange_workspace() || self.delivery.is_some() {
                    let slot = self.delivery.ok_or_else(mismatch)?;
                    let access = &mut rt.exchange_access;
                    if dest.parent() != access.work.as_deref() {
                        return Err(mismatch());
                    }
                    let inbox = access.network.inbox.as_mut().ok_or_else(mismatch)?;
                    inbox.batch.store(slot, i as usize - 1, &dest, data)?;
                    return Ok(Value::integer(1));
                }
                let _guard = log.then(crate::runtime_logs::write_guard);
                crate::execution::check()?;
                crate::settings::atomic_write(&dest, data).map_err(file_error)?;
                return Ok(Value::integer(1));
            }
            "AddCcRecipient" | "AddBccRecipient" | "DeleteCcRecipient" | "DeleteBccRecipient" => {
                let list = if key.ends_with("BccRecipient") {
                    &mut self.bcc
                } else {
                    &mut self.cc
                };
                let who = field(args)?;
                if key.starts_with("Add") {
                    if list.len() >= 1024 {
                        return Err(too_long());
                    }
                    list.push(who);
                } else {
                    list.retain(|n| n != &who)
                }
            }
            _ => return Err(unknown()),
        }
        Ok(Value::Null)
    }
    fn headers(
        &self,
        from: &str,
        token: &str,
        date: &str,
        part: Option<(usize, usize)>,
    ) -> Result<Vec<u8>> {
        let mut fields = format!("Date: {date}\r\nFrom: <{from}>\r\nTo: <{}>\r\n", self.to);
        if !self.cc.is_empty() {
            fields.push_str(&format!("Cc: <{}>\r\n", self.cc.join(">, <")));
        }
        let mut out = fields.into_bytes();
        let custom = self.headers.borrow();
        let mut names = custom
            .keys()
            .filter(|k| !k.starts_with('\0'))
            .cloned()
            .collect::<Vec<_>>();
        object_slots::sort_names(&mut names);
        for name in names {
            if matches!(custom[&name], Value::Null) {
                continue;
            }
            if name.is_empty()
                || !name.bytes().all(|b| b.is_ascii_graphic() && b != b':')
                || matches!(
                    name.to_ascii_lowercase().as_str(),
                    "from"
                        | "to"
                        | "cc"
                        | "bcc"
                        | "date"
                        | "subject"
                        | "message-id"
                        | "mime-version"
                        | "content-type"
                        | "content-transfer-encoding"
                        | "content-disposition"
                )
            {
                return Err(mismatch());
            }
            if matches!(custom.get(&name), Some(Value::Mail(_))) {
                return Err(mismatch());
            }
            let value = string_methods::argument(custom.get(&name))?;
            clean_field(&value)?;
            let encoded = encode(&value)?;
            if name.len() + encoded.len() > 996 {
                return Err(too_long());
            }
            push(&mut out, name.as_bytes())?;
            push(&mut out, b": ")?;
            push(&mut out, &encoded)?;
            push(&mut out, b"\r\n")?;
        }
        push(&mut out, b"Subject: ")?;
        push(&mut out, &encode(&self.subject)?)?;
        if let Some((n, total)) = part {
            push(&mut out, format!(" [{n}/{total}]").as_bytes())?;
        }
        let n = part.map_or(0, |p| p.0);
        push(
            &mut out,
            format!("\r\nMIME-Version: 1.0\r\nMessage-ID: <{token}-{n}@codex-ais>\r\n").as_bytes(),
        )?;
        Ok(out)
    }
    fn body(
        &self,
        rt: &Runtime<'_>,
        charset: &str,
        token: &str,
        mut out: Vec<u8>,
        size: usize,
    ) -> Result<Vec<u8>> {
        let boundary = format!("codex-{token}");
        let multipart = !self.outgoing.is_empty();
        if multipart {
            push(&mut out,format!("Content-Type: multipart/mixed; charset={charset}; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n").as_bytes())?;
        }
        let encoded = encode(&self.text)?;
        let binary = out.len() + encoded.len() + 128 > size
            || encoded.split(|b| *b == b'\n').any(|line| {
                line.len() > 998 || line.strip_suffix(b"\r").unwrap_or(line).contains(&b'\r')
            });
        let transfer = if binary { "base64" } else { "8bit" };
        push(&mut out,format!("Content-Type: text/plain; charset={charset}\r\nContent-Transfer-Encoding: {transfer}\r\n\r\n").as_bytes())?;
        if binary {
            append_encoded(&mut out, &encoded)?;
            if multipart {
                push(&mut out, b"\r\n")?;
            }
        } else {
            for line in encoded.split_inclusive(|b| *b == b'\n') {
                let line = line.strip_suffix(b"\n").unwrap_or(line);
                push(&mut out, line.strip_suffix(b"\r").unwrap_or(line))?;
                push(&mut out, b"\r\n")?;
            }
            if encoded.is_empty() {
                push(&mut out, b"\r\n")?;
            }
        }
        for path in &self.outgoing {
            push(&mut out,format!("--{boundary}\r\nContent-Type: application/octet-stream\r\nContent-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"").as_bytes())?;
            push(&mut out, &encode(filename(path)?)?)?;
            push(&mut out, b"\"\r\n\r\n")?;
            append_file(rt, path, &mut out)?;
            push(&mut out, b"\r\n")?;
        }
        if multipart {
            push(&mut out, format!("--{boundary}--\r\n").as_bytes())?;
        }
        Ok(out)
    }
    pub(super) fn send(
        &self,
        rt: &Runtime<'_>,
        mut settings: mail::Settings,
        charset: &str,
        limit: u32,
    ) -> Result<()> {
        let sender = if self.from.is_empty() {
            &settings.from
        } else {
            &self.from
        };
        mail::address(sender)?;
        let mut recipients = vec![self.to.as_str()];
        recipients.extend(self.cc.iter().chain(&self.bcc).map(String::as_str));
        for name in &recipients {
            mail::address(name)?;
        }
        clean_field(&self.subject)?;
        if charset.is_empty()
            || !charset
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
        {
            return Err(mismatch());
        }
        let id = super::super::SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let token = format!(
            "{}-{}-{id}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros()
        );
        let date = crate::ks::date::Date::now()?.gmt_string()?;
        let headers = self.headers(sender, &token, &date, None)?;
        let size = if limit == 0 {
            wire::MAX_FILE
        } else {
            (limit as usize).saturating_mul(1024)
        };
        let body = self.body(rt, charset, &token, headers, size)?;
        let ranges = message_ranges(&body, size)?;
        let count = ranges.len();
        if settings.from.is_empty() {
            settings.from = self.from.clone();
        }
        let mut stream = mail::smtp_begin(&settings, &recipients)?;
        for (i, range) in ranges.into_iter().enumerate() {
            crate::execution::check()?;
            if i > 0 {
                mail::smtp_envelope(&mut stream, &settings, &recipients)?;
            }
            if count > 1 {
                let part = i + 1;
                stream.send(&self.headers(
                    &settings.from,
                    &token,
                    &date,
                    Some((part, count)),
                )?)?;
                stream.send(format!("Content-Type: message/partial; charset={charset}; id=\"{token}@codex-ais\"; number={part}; total={count}\r\n\r\n").as_bytes())?;
            }
            write_data(&mut stream, &body[range])?;
            mail::smtp_accept(&mut stream)?;
        }
        mail::smtp_quit(stream);
        Ok(())
    }
    pub(super) fn receive(bytes: &mut [u8]) -> Result<Self> {
        // Optional script headers can precede the final generated MIME
        // header. The host uses the last Content-Type. mailparse uses the
        // first one. Ignore superseded fields in this private input buffer
        // without copying a potentially large attachment or editing its data.
        let mut previous = None;
        let mut offset = 0;
        for line in bytes.split_inclusive_mut(|&b| b == b'\n') {
            if line == b"\r\n" || line == b"\n" {
                break;
            }
            offset += line.len();
            if offset > 1024 * 1024 {
                return Err(too_long());
            }
            if line
                .get(..13)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"Content-Type:"))
            {
                if let Some(first) = previous.replace(&mut line[0]) {
                    *first = b'X';
                }
            }
        }
        let parsed = mail::parse_mime(bytes)?;
        let header = |n: &str| parsed.headers.get_first_value(n).unwrap_or_default();
        // The KS API exposes unencoded Subject octets as a KS string.
        // Message text, conversely, is decoded using the part charset.
        let subject = parsed
            .headers
            .get_first_header("Subject")
            .map(|h| {
                let bytes = h.get_value_raw();
                if bytes.is_ascii() {
                    h.get_value()
                } else {
                    crate::db::decode(bytes).trim().to_string()
                }
            })
            .unwrap_or_default();
        let address = |name| {
            let field = header(name);
            if let Some((_, addr)) = field.split_once('<') {
                if let Some((address, _)) = addr.split_once('>') {
                    return address.trim().to_string();
                }
            }
            field.trim().to_owned()
        };
        let mut msg = Self {
            received: true,
            from: address("From"),
            to: address("To"),
            subject,
            ..Self::new()
        };
        let multipart = parsed.ctype.mimetype.starts_with("multipart/");
        if !multipart && !parsed.ctype.mimetype.eq_ignore_ascii_case("text/plain") {
            msg.text = "Unsupported body".into();
            return Ok(msg);
        }
        let mut body = false;
        for part in parsed.parts().filter(|part| part.subparts.is_empty()) {
            let disposition = part.get_content_disposition();
            let name = disposition
                .params
                .get("filename")
                .or_else(|| part.ctype.params.get("name"));
            if let Some(name) = name.filter(|_| multipart) {
                let data = part.get_body_raw().map_err(|_| mismatch())?;
                msg.incoming.push((filename(name)?.to_uppercase(), data));
            } else if !body
                && part.ctype.mimetype.eq_ignore_ascii_case("text/plain")
                && (!multipart || part.headers.get_first_header("Content-Type").is_some())
            {
                // A single body defaults to text/plain and keeps its CRLF.
                // Multipart parsing recognizes explicitly typed text parts
                // and exposes their lines with LF to the script.
                let raw = part.get_body_raw().map_err(|_| mismatch())?;
                let mut text = if part.ctype.charset.eq_ignore_ascii_case("koi8-r") {
                    encoding_rs::KOI8_R
                        .decode_without_bom_handling(&raw)
                        .0
                        .into_owned()
                } else {
                    crate::db::decode(&raw)
                };
                if multipart {
                    text = text.replace("\r\n", "\n");
                    text.push('\n');
                }
                msg.text = text;
                body = true;
            }
        }
        Ok(msg)
    }
}

// SMTP requires a final CRLF per DATA. Some receivers discard that CRLF
// before joining the parts. Split only between base64 rows or before an
// optional blank line at the end of a base64 section. Both interpretations
// preserve the decoded body and the next multipart boundary.
fn message_ranges(body: &[u8], size: usize) -> Result<Vec<std::ops::Range<usize>>> {
    if body.len() <= size {
        return Ok(vec![0..body.len()]);
    }
    let mut parts = Vec::new();
    let mut start = 0;
    let mut last = 0;
    let mut pos = 0;
    let mut encoded = false;
    let mut header = true;
    let mut may_break = false;
    for line in body.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"--") {
            header = true;
            encoded = false;
            may_break = false;
        }
        if may_break {
            last = pos;
        }
        if pos + line.len() - start > size && last > start {
            crate::execution::check()?;
            if parts.len() >= 99_999 {
                return Err(too_long());
            }
            parts.push(start..last);
            start = last;
        }
        if header {
            if line == b"\r\n" {
                header = false;
            } else if line.eq_ignore_ascii_case(b"Content-Transfer-Encoding: base64\r\n") {
                encoded = true;
            }
            may_break = false;
        } else {
            may_break = encoded && line != b"\r\n";
        }
        pos += line.len();
    }
    parts.push(start..body.len());
    Ok(parts)
}

fn write_data(stream: &mut wire::Wire, bytes: &[u8]) -> Result<()> {
    // Quote leading dots once. Send base64 lines in blocks, avoiding a
    // separate socket flush for every 57 bytes of attachment data.
    let mut start = 0;
    for (n, &byte) in bytes.iter().enumerate() {
        if byte == b'.' && (n == 0 || bytes[n - 1] == b'\n') {
            stream.send(&bytes[start..n])?;
            stream.send(b".")?;
            start = n;
        } else if n - start >= 64 * 1024 {
            stream.send(&bytes[start..n])?;
            start = n;
        }
    }
    stream.send(&bytes[start..])
}
