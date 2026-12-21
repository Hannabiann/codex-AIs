//! Host objects shared by interpreted and compiled KS. Connections and
//! credentials belong to the creating executor, never to the DB4 snapshot.
use super::{mail, wire, *};
use std::{collections::BTreeSet, fmt};

#[path = "mail_message.rs"]
mod message;
use message::Letter;
#[path = "mail_batch.rs"]
mod batch;
#[path = "mail_directory.rs"]
mod directory;
type Result<T> = std::result::Result<T, Fault>;

#[derive(Clone)]
pub(in super::super) struct Handle(Rc<RefCell<State>>);

enum State {
    Account(Account),
    Letter(Letter),
}

struct Account {
    settings: mail::Settings,
    ssl: bool,
    charset: String,
    limit: u32,
    log: Value,
    session: Option<Box<Inbox>>,
}

pub(super) struct Inbox {
    batch: batch::Batch,
    pop: mail::Pop,
    letters: Vec<directory::Entry>,
    deleted: BTreeSet<usize>,
    slots: usize,
}

impl fmt::Debug for Handle {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("[mail handle]")
    }
}

fn text(value: &Value) -> Result<String> {
    if matches!(value, Value::Mail(_)) {
        return Err(mismatch());
    }
    Ok(value.text().split('\0').next().unwrap_or("").to_owned())
}
fn string(value: &str) -> Value {
    Value::String(value.into())
}
fn mismatch() -> Fault {
    Fault::api(7002, "")
}
fn unknown() -> Fault {
    Fault::api(7010, "")
}
fn transport(error: Fault) -> Fault {
    match error {
        Fault::Host(_) if crate::execution::cancelled() => error,
        Fault::Host(s) if s.starts_with("DNS ") => Fault::api(750, "Host unknown"),
        Fault::Host(s) if s.starts_with("Не удалось подключиться") => {
            Fault::api(749, "Can't connect to host")
        }
        Fault::Host(s) => Fault::api(668, s),
        other => other,
    }
}

// A script can construct a server name from arbitrary request parameters.
// Authorize an exact scheme, host and port before DNS or any socket I/O.
// This does not grant access to the separately scoped package exchange.
fn endpoint(rt: &Runtime<'_>, raw: &str, ssl: bool, proto: &str) -> Result<String> {
    let (port, secure) = if proto == "smtp" {
        (25, 465)
    } else {
        (110, 995)
    };
    let raw = if ssl && !raw.contains("://") {
        format!("{proto}s://{raw}")
    } else {
        raw.to_owned()
    };
    let parsed = wire::Endpoint::parse(&raw, proto, port, secure)?;
    let configured = std::env::var("KODEKS_KS_MAIL").unwrap_or_default();
    let allowed = configured
        .split(',')
        .filter(|s| s.contains("://"))
        .any(|s| {
            wire::Endpoint::parse(s.trim(), proto, port, secure).is_ok_and(|v| {
                v.host.eq_ignore_ascii_case(&parsed.host)
                    && v.port == parsed.port
                    && v.tls == parsed.tls
                    && v.starttls == parsed.starttls
            })
        });
    if !rt.registry_write_allowed || !allowed || (ssl && !(parsed.tls || parsed.starttls)) {
        return Err(Fault::api(668, "KS mail endpoint is not enabled"));
    }
    Ok(raw)
}

impl Account {
    fn new() -> Self {
        Self {
            settings: mail::Settings {
                smtp: String::new(),
                pop: String::new(),
                from: String::new(),
                user: String::new(),
                password: String::new(),
            },
            ssl: false,
            charset: "koi8-r".into(),
            limit: 1024,
            log: Value::Null,
            session: None,
        }
    }
    fn set(&mut self, key: &str, value: Value) -> Result<()> {
        match key {
            "From" => self.settings.from = text(&value)?,
            "Server" | "InServer" | "OutServer" => {
                self.session = None;
                self.settings.smtp = text(&value)?;
                self.settings.pop.clone_from(&self.settings.smtp);
            }
            "LoginName" => {
                self.session = None;
                self.settings.user = text(&value)?;
            }
            "Password" => {
                self.session = None;
                self.settings.password = text(&value)?;
            }
            "SSL" => {
                let Value::Bool(on) = value else {
                    return Err(mismatch());
                };
                self.session = None;
                self.ssl = on;
            }
            "MaxLetterSize" => {
                let Value::Number(Number::Integer(n)) = value else {
                    return Err(mismatch());
                };
                // Stored as a 32-bit byte count and returned in KiB.
                self.limit = (n as u32).wrapping_mul(1024) / 1024;
            }
            "DefaultCharset" => self.charset = text(&value)?,
            "Log"
                if matches!(
                    value,
                    Value::Bool(_)
                        | Value::String(_)
                        | Value::Number(_)
                        | Value::Null
                        | Value::LogFile(_)
                        | Value::ReadStream(_)
                ) =>
            {
                self.log = value
            }
            "Log" => return Err(mismatch()),
            _ => return Err(unknown()),
        }
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Value> {
        Ok(match key {
            "From" => string(&self.settings.from),
            "Server" | "InServer" | "OutServer" => string(&self.settings.smtp),
            "LoginName" => string(&self.settings.user),
            "Password" => string(&self.settings.password),
            "SSL" => Value::Bool(self.ssl),
            "MaxLetterSize" => Value::integer(i64::from(self.limit)),
            "Log" => self.log.clone(),
            "DefaultCharset" => string(&self.charset),
            "Send" | "Delete" | "Statistic" | "Receive" => Value::Native("method.unbound".into()),
            _ => Value::Null,
        })
    }
    /// The workspace and its endpoint grant are request-local. A Mail
    /// retained in a script cannot keep an authorized connection alive.
    fn exchange_account(&self, rt: &Runtime<'_>, read: bool) -> Result<Option<network::Config>> {
        let a = &rt.exchange_access;
        if !rt.in_exchange_workspace() {
            return Ok(None);
        }
        let cfg = a
            .network
            .config
            .as_ref()
            .filter(|c| c.kind == "email" && a.receive == read)
            .ok_or_else(|| Fault::api(668, "Mail is not authorized for this exchange"))?;
        let s = &self.settings;
        if s.user != cfg.mail.user
            || s.password != cfg.mail.password
            || s.from != cfg.mail.from
            || self.ssl
            || (if read {
                s.pop != cfg.mail.pop
            } else {
                s.smtp != cfg.mail.smtp
            })
        {
            return Err(Fault::api(
                668,
                "Exchange mail account differs from its configuration",
            ));
        }
        Ok(Some(cfg.clone()))
    }
    fn call(&mut self, rt: &mut Runtime<'_>, key: &str, args: &[Value]) -> Result<Value> {
        if key == "Send" {
            let Some(Value::Mail(handle)) = args.first() else {
                return Err(mismatch());
            };
            let object = handle.0.try_borrow().map_err(|_| mismatch())?;
            let State::Letter(letter) = &*object else {
                return Err(mismatch());
            };
            let mut settings = self.settings.clone();
            if let Some(config) = self.exchange_account(rt, false)? {
                letter.check_delivery(rt, &config)?;
                // Volume splitting belongs to the archive in this profile,
                // never wrap an archive part in a second message/partial.
                letter.send(rt, settings, &self.charset, 0)?;
            } else {
                settings.smtp = endpoint(rt, &settings.smtp, self.ssl, "smtp")?;
                letter.send(rt, settings, &self.charset, self.limit)?;
            }
            return Ok(Value::Bool(true));
        }
        let index = match key {
            "Statistic" => None,
            "Receive" | "Delete" => Some(stream_read::integer(args)? as usize),
            _ => return Err(unknown()),
        };
        let mut settings = self.settings.clone();
        let grant = self.exchange_account(rt, true)?;
        let mut inbox = if let Some(cfg) = &grant {
            let state = &mut rt.exchange_access.network;
            if let Some(v) = state.inbox.take() {
                v
            } else {
                if state.lease.is_some() {
                    return Err(Fault::api(668, "POP session has failed"));
                }
                state.lease = Some(network::acquire(cfg)?);
                Box::new(Inbox::connect(&settings)?)
            }
        } else {
            settings.pop = endpoint(rt, &settings.pop, self.ssl, "pop3")?;
            match self.session.take() {
                Some(s) => s,
                None => Box::new(Inbox::connect(&settings)?),
            }
        };
        let result = match index {
            // Receive and Delete use the last directory, never a fresh
            // numbering. Before the first Statistic there is no valid index.
            None => {
                if grant.is_some() && inbox.slots != 0 {
                    return Err(Fault::api(668, "Exchange directory already read"));
                }
                inbox.refresh()?;
                Value::integer(inbox.letters.len() as i64)
            }
            Some(i) => {
                let entry = i.checked_sub(1).and_then(|i| inbox.letters.get(i));
                if key == "Delete" {
                    if grant.is_some() {
                        inbox.batch.acknowledge(i)?;
                    }
                    if let Some(entry) = entry {
                        for &part in &entry.parts {
                            if inbox.deleted.insert(part) {
                                inbox.pop.delete(part)?;
                            }
                        }
                    }
                    Value::Bool(true)
                } else if let Some(entry) =
                    entry.filter(|e| !e.parts.iter().any(|i| inbox.deleted.contains(i)))
                {
                    let mut letter = entry.read(&mut inbox.pop)?;
                    if grant.is_some() {
                        inbox.batch.track(i, &mut letter)?;
                    }
                    Value::Mail(Handle(Rc::new(RefCell::new(State::Letter(letter)))))
                } else {
                    Value::Null
                }
            }
        };
        if grant.is_some() {
            rt.exchange_access.network.inbox = Some(inbox);
        } else {
            self.session = Some(inbox);
        }
        Ok(result)
    }
}

impl Inbox {
    pub(super) fn archive(&self, work: &Path, name: &str) -> Result<(String, String)> {
        self.batch.archive(work, name)
    }
    pub(super) fn accept(&mut self, id: String) {
        self.batch.accept(id);
    }
    pub(super) fn finish(&mut self) -> Result<()> {
        self.batch.check_commit()?;
        self.pop.quit()
    }
    fn connect(settings: &mail::Settings) -> Result<Self> {
        let pop = mail::Pop::login(settings)?;
        Ok(Self {
            batch: batch::Batch::default(),
            slots: 0,
            pop,
            letters: vec![],
            deleted: Default::default(),
        })
    }
    fn refresh(&mut self) -> Result<()> {
        self.pop.refresh()?;
        let mut directory = directory::Directory::default();
        // POP numbers in a live session are stable across DELE, while STAT
        // counts only the remaining messages. Do not renumber the suffix.
        self.slots = self.slots.max(self.pop.messages);
        let mut top = true;
        for index in 1..=self.slots {
            if self.deleted.contains(&index) {
                continue;
            }
            crate::execution::check()?;
            let headers = if top { self.pop.headers(index)? } else { None };
            top = headers.is_some();
            directory.add(index, headers.as_deref())?;
        }
        self.letters = directory.complete(&self.letters);
        Ok(())
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        if let Some(inbox) = &mut self.session {
            // A disconnected POP transaction must not commit its deletions.
            if !crate::execution::cancelled() && !std::thread::panicking() {
                inbox.pop.close_session();
            }
        }
    }
}

impl Handle {
    pub(in super::super) fn new(name: &str) -> Self {
        Self(Rc::new(RefCell::new(if name == "Mail" {
            State::Account(Account::new())
        } else {
            State::Letter(Letter::new())
        })))
    }
    pub(in super::super) fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub(in super::super) fn headers(&self) -> Option<Object> {
        match &*self.0.borrow() {
            State::Letter(v) => Some(v.headers.clone()),
            _ => None,
        }
    }
    pub(in super::super) fn name(&self) -> &'static str {
        match &*self.0.borrow() {
            State::Account(_) => "Mail",
            State::Letter(v) if v.received => "Object",
            State::Letter(_) => "Message",
        }
    }
    pub(in super::super) fn contains(&self, key: &str) -> bool {
        match &*self.0.borrow() {
            State::Account(_) => matches!(
                key,
                "Server"
                    | "InServer"
                    | "OutServer"
                    | "From"
                    | "LoginName"
                    | "Password"
                    | "MaxLetterSize"
                    | "DefaultCharset"
                    | "SSL"
                    | "Log"
                    | "Send"
                    | "Statistic"
                    | "Receive"
                    | "Delete"
            ),
            State::Letter(_) => Letter::contains(key),
        }
    }
    pub(in super::super) fn get(&self, key: &str) -> Result<Value> {
        match &*self.0.borrow() {
            State::Account(v) => v.get(key),
            State::Letter(v) => v.get(key),
        }
    }
    pub(in super::super) fn set(&self, key: &str, value: Value) -> Result<()> {
        match &mut *self.0.try_borrow_mut().map_err(|_| mismatch())? {
            State::Account(v) => v.set(key, value),
            State::Letter(v) => v.set(key, value),
        }
    }
    pub(in super::super) fn call(
        &self,
        rt: &mut Runtime<'_>,
        key: &str,
        args: &[Value],
    ) -> Result<Value> {
        if key == "toString" {
            return Ok(Value::Null);
        }
        let result = match &mut *self.0.try_borrow_mut().map_err(|_| mismatch())? {
            State::Account(v) => v.call(rt, key, args),
            State::Letter(v) => v.call(rt, key, args),
        };
        // KS may catch a POP error, count it, and call cleanup anyway.
        // Never acknowledge deletes from a partially failed session.
        if result.is_err()
            && rt.exchange_access.receive
            && rt.exchange_access.network.inbox.is_none()
            && rt.exchange_access.network.lease.is_some()
        {
            rt.exchange_access.network.failed = true;
        }
        result.map_err(transport)
    }
}
