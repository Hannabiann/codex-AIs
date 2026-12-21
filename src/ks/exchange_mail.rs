use super::{
    wire::{self, Endpoint, Wire, MAX_FILE},
    Fault,
};
pub(super) const MARKER: &str = "SENDDOCSIDENTIFICATIONLABEL";
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Settings {
    pub smtp: String,
    pub pop: String,
    pub from: String,
    pub user: String,
    pub password: String,
}
pub(super) fn address(s: &str) -> Result<&str, Fault> {
    wire::clean(s)?;
    if s.is_empty() || !s.contains('@') || s.contains(['<', '>', ' ', '\t']) || !s.is_ascii() {
        return Err("Ожидается почтовый адрес вида user@example.org".into());
    }
    Ok(s)
}
pub(super) fn smtp_begin(settings: &Settings, recipients: &[&str]) -> Result<Wire, Fault> {
    let mut stream = smtp_connect(settings, recipients)?;
    smtp_envelope(&mut stream, settings, recipients)?;
    Ok(stream)
}
fn smtp_connect(settings: &Settings, recipients: &[&str]) -> Result<Wire, Fault> {
    address(&settings.from)?;
    if recipients.is_empty() {
        return Err("SMTP: получатель не задан".into());
    }
    for to in recipients {
        address(to)?;
    }
    let endpoint = Endpoint::parse(&settings.smtp, "smtp", 25, 465)?;
    let mut stream = Wire::connect(&endpoint)?;
    stream.expect(&[220])?;
    stream.command("EHLO codex-ais")?;
    let (code, mut capabilities) = stream.reply()?;
    if code != 250 {
        stream.command("HELO codex-ais")?;
        stream.expect(&[250])?;
        capabilities.clear();
    }
    let upgrade = endpoint.starttls
        || (!endpoint.tls && capabilities.to_ascii_uppercase().contains("STARTTLS"));
    if upgrade {
        stream.command("STARTTLS")?;
        stream.expect(&[220])?;
        stream.tls(&endpoint.host)?;
        stream.command("EHLO codex-ais")?;
        capabilities = stream.expect(&[250])?;
    }
    let caps = capabilities.to_ascii_uppercase();
    // Legacy Mail uses the account for POP3; use it for SMTP only when AUTH
    // is advertised. Plain relays remain compatible with the original.
    if !settings.user.is_empty()
        && caps
            .lines()
            .any(|s| s.get(4..).is_some_and(|s| s.starts_with("AUTH")))
    {
        if caps.contains("PLAIN") {
            let auth = super::super::base64::encode_bytes(
                format!("\0{}\0{}", settings.user, settings.password).as_bytes(),
            )?;
            stream.command(&format!("AUTH PLAIN {auth}"))?;
            let (code, _) = stream.reply()?;
            if code == 334 {
                stream.command(&auth)?;
                stream.expect(&[235])?;
            } else if code != 235 {
                return Err(format!("SMTP: отказ авторизации ({code})").into());
            }
        } else if caps.contains("LOGIN") {
            stream.command("AUTH LOGIN")?;
            stream.expect(&[334])?;
            stream.command(&super::super::base64::encode_bytes(
                settings.user.as_bytes(),
            )?)?;
            stream.expect(&[334])?;
            stream.command(&super::super::base64::encode_bytes(
                settings.password.as_bytes(),
            )?)?;
            stream.expect(&[235])?;
        } else {
            return Err("SMTP: сервер не поддерживает AUTH PLAIN/LOGIN".into());
        }
    }
    Ok(stream)
}
pub(super) fn smtp_envelope(
    stream: &mut Wire,
    settings: &Settings,
    recipients: &[&str],
) -> Result<(), Fault> {
    stream.command(&format!("MAIL FROM:<{}>", address(&settings.from)?))?;
    stream.expect(&[250])?;
    for to in recipients {
        stream.command(&format!("RCPT TO:<{}>", address(to)?))?;
        stream.expect(&[250, 251])?;
    }
    stream.command("DATA")?;
    stream.expect(&[354])?;
    Ok(())
}
pub(super) fn smtp_accept(stream: &mut Wire) -> Result<(), Fault> {
    stream.send(b".\r\n")?;
    stream.expect(&[250])?;
    Ok(())
}
pub(super) fn smtp_quit(mut stream: Wire) {
    // A successful DATA response means delivery was accepted. A lost QUIT
    // reply must not turn that into an automatic duplicate transmission.
    let _ = stream.command("QUIT");
    let _ = stream.expect(&[221]);
}
pub(super) struct Pop {
    wire: Wire,
    pub messages: usize,
    acknowledged: bool,
}
impl Pop {
    pub fn login(settings: &Settings) -> Result<Self, Fault> {
        let endpoint = Endpoint::parse(&settings.pop, "pop3", 110, 995)?;
        let mut result = Self {
            wire: Wire::connect(&endpoint)?,
            messages: 0,
            acknowledged: false,
        };
        result.ok()?;
        if endpoint.starttls {
            result.wire.command("STLS")?;
            result.ok()?;
            result.wire.tls(&endpoint.host)?;
        }
        result
            .wire
            .command(&format!("USER {}", wire::clean(&settings.user)?))?;
        result.ok()?;
        result
            .wire
            .command(&format!("PASS {}", wire::clean(&settings.password)?))?;
        result.ok()?;
        Ok(result)
    }
    pub fn refresh(&mut self) -> Result<(), Fault> {
        self.wire.reset_idle();
        self.wire.command("STAT")?;
        let stat = self.ok()?;
        self.messages = stat
            .split_whitespace()
            .nth(1)
            .ok_or("POP3: неверный STAT")?
            .parse()
            .map_err(|_| "POP3: неверное число писем")?;
        if self.messages > 100000 {
            return Err("POP3: слишком много писем в ящике обмена".into());
        }
        Ok(())
    }
    fn ok(&mut self) -> Result<String, Fault> {
        let line = String::from_utf8_lossy(&self.wire.line()?).into_owned();
        if !line.starts_with("+OK") {
            return Err("POP3: сервер отклонил команду".into());
        }
        Ok(line)
    }
    pub fn receive_bounded(&mut self, index: usize, limit: usize) -> Result<Vec<u8>, Fault> {
        self.wire.reset_idle();
        self.wire.command(&format!("RETR {index}"))?;
        self.ok()?;
        self.multiline(limit.min(MAX_FILE))
    }
    /// TOP is optional on POP3 servers. Do not download a whole mailbox
    /// just to list its messages when this extension is unavailable.
    pub fn headers(&mut self, index: usize) -> Result<Option<Vec<u8>>, Fault> {
        self.wire.reset_idle();
        self.wire.command(&format!("TOP {index} 0"))?;
        let line = self.wire.line()?;
        if line.starts_with(b"-ERR") {
            return Ok(None);
        }
        if !line.starts_with(b"+OK") {
            return Err("POP3: неверный ответ TOP".into());
        }
        self.multiline(1024 * 1024).map(Some)
    }
    fn multiline(&mut self, limit: usize) -> Result<Vec<u8>, Fault> {
        let mut data = Vec::new();
        loop {
            let line = self.wire.line()?;
            if line == b".\r\n" || line == b".\n" {
                break;
            }
            let line = if line.starts_with(b"..") {
                &line[1..]
            } else {
                &line
            };
            if data.len().saturating_add(line.len()) > limit {
                return Err("POP3: превышен предел размера сообщения".into());
            }
            data.extend_from_slice(line);
        }
        Ok(data)
    }
    pub fn delete(&mut self, index: usize) -> Result<(), Fault> {
        self.wire.reset_idle();
        self.wire.command(&format!("DELE {index}"))?;
        self.ok()?;
        self.acknowledged = true;
        Ok(())
    }
    pub fn quit(&mut self) -> Result<(), Fault> {
        self.wire.reset_idle();
        self.wire.command("QUIT")?;
        self.ok()?;
        self.acknowledged = false;
        Ok(())
    }
    // Drain the final acknowledgement so a TCP reset does not discard a
    // pending QUIT. An unsuccessful session is dropped without calling this.
    pub fn close_session(&mut self) {
        if self.wire.begin_close().is_err() {
            return;
        }
        if !self.acknowledged && self.wire.command("RSET").is_ok() {
            let _ = self.ok();
        }
        let _ = self.quit();
    }
}
pub(super) fn parse_mime(bytes: &[u8]) -> Result<mailparse::ParsedMail<'_>, Fault> {
    // mailparse descends recursively; cap the number of MIME headers before
    // invoking it, so hostile nesting cannot exhaust the executor stack.
    if bytes
        .windows(13)
        .filter(|w| w.eq_ignore_ascii_case(b"content-type:"))
        .take(129)
        .count()
        > 128
    {
        return Err("Слишком много MIME-частей в письме обмена".into());
    }
    mailparse::parse_mail(bytes).map_err(|e| format!("MIME: {e}").into())
}
